//! Type checker: unification-based inference, template-style monomorphization
//! of generics, method lookup, closures, patterns.
//!
//! Generic functions are checked per instantiation (like C++ templates): the
//! body is type-checked with the type parameters bound to concrete types, so
//! every function that reaches code generation is monomorphic.

use crate::ast::*;
use crate::error::{FireflyError, Result};
use crate::hir::*;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

mod asm;
mod bounds;
mod boxes;
use nulls::{cell_ty, uncell};
mod builtins;
pub(crate) use builtins::builtin_names;
#[cfg(test)]
pub(crate) use builtins::is_builtin;
mod class;
pub(crate) mod diag;
mod exc;
mod ffi;
mod overload;
mod reflect;
mod serde;
mod expr;
mod stmt;
mod hash;
mod synth;
mod nulls;
mod units;
mod values;
mod zonk;
mod suggest;
mod uncalled;

pub struct FnDecl {
    pub item: Rc<FnItem>,
    pub impl_id: Option<usize>,
    pub n_impl_generics: usize,
    /// impl generics followed by the function's own generics
    pub generics: Vec<GenericParam>,
    pub is_prelude: bool,
}

pub struct ImplDecl {
    pub generics: Vec<GenericParam>,
    pub self_ty: TypeExpr,
    pub methods: HashMap<String, usize>,
}

/// A static field of a generic class whose type mentions the class's type parameters.
#[derive(Clone)]
pub struct GStatic {
    pub class: String,
    pub field: String,
    pub generics: Vec<String>,
    pub ty: crate::ast::TypeExpr,
    /// name of the synthesized static method returning the initial value
    pub init: Option<String>,
}

pub struct ClassDecl {
    pub fields: Vec<FieldItem>,
    pub parent: Option<TypeExpr>,
    pub interfaces: Vec<TypeExpr>,
    pub is_abstract: bool,
    pub is_final: bool,
    pub generic_free: bool,
    pub line: u32,
    pub col: u32,
}

pub struct IfaceDecl {
    pub extends: Vec<TypeExpr>,
}

pub enum AdtKind {
    Struct(Vec<(String, TypeExpr)>),
    Enum(Vec<VariantItem>),
    Class(ClassDecl),
    Interface(IfaceDecl),
}

pub struct AdtDecl {
    pub name: String,
    pub generics: Vec<GenericParam>,
    pub kind: AdtKind,
}

pub struct Capture {
    pub outer_id: usize,
    pub local_id: usize,
    pub ty: Ty,
}

pub struct FnCtx {
    pub scopes: Vec<HashMap<String, usize>>,
    pub var_tys: Vec<Ty>,
    pub ret: Ty,
    pub loop_depth: u32,
    /// label of each enclosing loop (innermost last)
    pub labels: Vec<Option<String>>,
    pub pending_label: Option<String>,
    pub is_lambda: bool,
    pub captures: Vec<Capture>,
    pub cap_names: HashMap<String, usize>,
    pub captured_ids: HashSet<usize>,
    pub ret_seen: bool,
    /// variables stored in a shared cell (List<T> of length 1) because a closure assigns them
    pub boxed: HashSet<usize>,
    pub is_main: bool,
    /// the body of a function with `yield`
    pub is_generator: bool,
    /// depth of enclosing `unsafe` blocks
    pub unsafe_depth: u32,
    /// in a function marked `throws`: its declared result type (`void` is `bool`)
    pub throws_inner: Option<Ty>,
    pub throws_void: bool,
    /// enclosing `try` blocks (innermost last)
    pub tries: Vec<exc::TryFrame>,
    /// source names of declared variables (for debug info)
    pub var_names: HashMap<usize, String>,
    /// nullable locals currently known to be non-null (see nulls.rs), saved per scope
    pub narrowed: HashSet<usize>,
    pub narrow_saved: Vec<HashSet<usize>>,
}

impl FnCtx {
    pub fn new(ret: Ty, is_lambda: bool) -> Self {
        FnCtx {
            scopes: vec![HashMap::new()],
            var_tys: Vec::new(),
            ret,
            loop_depth: 0,
            labels: Vec::new(),
            pending_label: None,
            is_lambda,
            captures: Vec::new(),
            cap_names: HashMap::new(),
            captured_ids: HashSet::new(),
            ret_seen: false,
            boxed: HashSet::new(),
            is_main: false,
            is_generator: false,
            unsafe_depth: 0,
            throws_inner: None,
            throws_void: false,
            tries: Vec::new(),
            var_names: HashMap::new(),
            narrowed: HashSet::new(),
            narrow_saved: Vec::new(),
        }
    }
}

pub struct State {
    pub vars: Vec<Option<Ty>>,
    /// the variables in the order in which they were bound, to undo that (see `mark`)
    pub bound: Vec<u32>,
    /// in a function of the standard library: its own methods come first there
    pub in_std: bool,
    pub ctxs: Vec<FnCtx>,
    pub env: HashMap<String, Ty>,
    pub lambdas: Vec<usize>,
    pub const_depth: u32,
    pub zline: u32,
    /// types handled as references before they were known: `T?` with `T` still open (nulls.rs)
    pub must_ref: Vec<(Ty, u32)>,
}

impl State {
    pub fn new(env: HashMap<String, Ty>) -> Self {
        State { vars: Vec::new(), bound: Vec::new(), in_std: false, ctxs: Vec::new(), env, lambdas: Vec::new(), const_depth: 0, zline: 0, must_ref: Vec::new() }
    }
}

#[derive(Clone)]
pub enum Want {
    /// the value is thrown away
    Discard,
    Value(Option<Ty>),
}

/// Numbers of impls, in order.
#[derive(Default)]
pub struct Impls {
    all: Vec<usize>,
    /// by the name of the type they are for
    named: HashMap<String, Vec<usize>>,
    /// for arrays, tuples and every type (`impl<T> T`)
    other: Vec<usize>,
}

pub struct Checker {
    pub fns: Vec<FnDecl>,
    pub free_fns: HashMap<String, usize>,
    pub adts: HashMap<String, Rc<AdtDecl>>,
    pub impls: Vec<ImplDecl>,
    /// the impls that have a method, by its name: those of the library, others
    pub impls_with: HashMap<String, [Impls; 2]>,
    pub consts: HashMap<String, ConstItem>,
    pub units: HashMap<String, (f64, Vec<(String, i32)>)>,
    pub unit_offsets: HashMap<String, f64>,
    pub externs: HashMap<String, usize>,
    pub extern_items: Vec<crate::ast::ExternItem>,
    pub extern_sigs: Vec<crate::hir::ExternSig>,
    pub links: Vec<String>,
    /// `extern struct` names (C layout)
    pub c_structs: HashSet<String>,
    /// `value struct` names (see values.rs)
    pub values: HashSet<String>,
    /// Firefly function -> its C-callable callback version (see ffi.rs)
    pub ffi_callbacks: HashMap<usize, usize>,
    /// REPL mode (see tools.rs): every top-level variable is a global, redeclaring one shadows it
    pub repl: bool,
    /// unqualified variants (`Some`, `None`, `Ok`, `Err`): name -> (enum, index)
    pub global_variants: HashMap<String, (String, usize)>,
    /// a name that several enums have, in a file with one of them
    pub near_variants: HashMap<(usize, String), (String, usize)>,
    /// a name that several enums have: the enums
    pub unclear_variants: HashMap<String, Vec<String>>,
    pub funcs: Vec<Option<TFunc>>,
    pub inst: HashMap<(usize, Vec<Ty>), usize>,
    pub queue: Vec<(usize, Vec<Ty>, usize)>,
    pub adt_cache: HashMap<Ty, AdtInfo>,
    pub repr_cache: HashMap<(Ty, bool), usize>,
    /// derived JSON encoders (true) and decoders (false) per type
    pub serde_cache: HashMap<(Ty, bool), usize>,
    pub eq_cache: HashMap<Ty, usize>,
    pub hash_cache: HashMap<Ty, usize>,
    /// key type -> its hash and equality functions for maps
    pub map_key_cache: HashMap<Ty, [usize; 2]>,
    pub wrappers: HashMap<usize, usize>,
    /// class / interface name -> impl block holding its methods
    pub class_impl: HashMap<String, usize>,
    pub class_ids: HashMap<String, i64>,
    /// virtual method slots: (declaring root, method name)
    pub slots: Vec<(String, String)>,
    pub slot_ids: HashMap<(String, String), usize>,
    pub live_classes: Vec<Ty>,
    pub live_set: HashSet<Ty>,
    pub vtables: HashMap<Ty, Vec<Option<usize>>>,
    /// up to which slot the vtable of a class is filled in
    pub vt_done: HashMap<Ty, usize>,
    pub global_names: HashSet<String>,
    /// `static` class fields: (class, field) -> name of the global variable holding it
    pub statics: HashMap<(String, String), String>,
    /// statics of generic classes whose type mentions a type parameter: one global per
    /// instantiation (see `class.rs` `gstatic_global`); mangled name -> declaration
    pub gstatics: HashMap<String, GStatic>,
    pub gstatic_globals: HashMap<(String, Vec<Ty>), usize>,
    /// initialisers of per-instantiation statics, run at the start of main
    pub gstatic_inits: Vec<TStmt>,
    /// the last throwing lambda had an expression without a value as its body
    pub lambda_void: bool,
    pub shared_vars: HashSet<crate::astwalk::DeclKey>,
    /// The type expected of the call at this address, until its signature is known.
    pub call_hint: Option<(usize, Ty)>,
    pub globals: HashMap<String, usize>,
    /// lines of code inside `unsafe { }` (see races.rs)
    pub unsafe_lines: HashSet<u32>,
    /// classes and data classes that are not the library's
    pub own_classes: HashSet<String>,
    pub global_tys: Vec<Ty>,
    pub st: State,
    /// overloaded free functions: name -> every declaration
    pub fn_overloads: HashMap<String, Vec<usize>>,
    /// method names declared more than once in some class/interface/impl (registered mangled)
    pub method_ovl: HashSet<String>,
    /// default values and JSON names of fields and variants, by type and name
    pub notes: HashMap<(String, String), FieldNote>,
    /// overloaded method base name -> mangled names (`name#types`)
    pub method_variants: HashMap<String, Vec<String>>,
    /// inline assembly was used (see asm.rs)
    pub uses_asm: bool,
    /// the `?.` being checked is the left side of `??`, so it may yield a non-reference type
    pub null_scalar_ok: bool,
    /// what `try from_json(x)` is to become, from where it stands
    pub json_hint: Option<Ty>,
    /// the `?.m()` being checked is a statement: its result is discarded
    pub null_discard: bool,
    /// generic instantiations whose bounds were checked (see bounds.rs)
    pub bounds_done: HashSet<(usize, Vec<Ty>)>,
}

pub fn err<T>(line: u32, col: u32, msg: impl Into<String>) -> Result<T> {
    Err(FireflyError::new(line, col, msg))
}

pub(crate) const BUILTIN_TYPE_NAMES: &[&str] = &["int", "float", "bool", "string", "void", "List", "Map", "Self", "char", "f32", "f64", "i64", "i8", "i16", "i32", "u8", "u16", "u32", "u64", "byte", "ptr"];

impl Checker {
    // ------------------------------------------------------------ set-up

    pub fn new(mut items: Items) -> Result<Checker> {
        values::shadow_prelude_types(&mut items);
        let mut ck = Checker {
            fns: Vec::new(),
            free_fns: HashMap::new(),
            adts: HashMap::new(),
            impls: Vec::new(),
            impls_with: HashMap::new(),
            consts: HashMap::new(),
            units: HashMap::new(),
            unit_offsets: HashMap::new(),
            externs: HashMap::new(),
            extern_items: Vec::new(),
            extern_sigs: Vec::new(),
            links: Vec::new(),
            c_structs: HashSet::new(),
            values: HashSet::new(),
            ffi_callbacks: HashMap::new(),
            repl: false,
            global_variants: HashMap::new(),
            near_variants: HashMap::new(),
            unclear_variants: HashMap::new(),
            funcs: Vec::new(),
            inst: HashMap::new(),
            queue: Vec::new(),
            adt_cache: HashMap::new(),
            repr_cache: HashMap::new(),
            serde_cache: HashMap::new(),
            eq_cache: HashMap::new(),
            hash_cache: HashMap::new(),
            map_key_cache: HashMap::new(),
            wrappers: HashMap::new(),
            class_impl: HashMap::new(),
            class_ids: HashMap::new(),
            slots: Vec::new(),
            slot_ids: HashMap::new(),
            live_classes: Vec::new(),
            vtables: HashMap::new(),
            vt_done: HashMap::new(),
            live_set: HashSet::new(),
            global_names: HashSet::new(),
            statics: HashMap::new(),
            gstatics: HashMap::new(),
            gstatic_globals: HashMap::new(),
            gstatic_inits: Vec::new(),
            lambda_void: false,
            shared_vars: HashSet::new(),
            call_hint: None,
            globals: HashMap::new(),
            unsafe_lines: HashSet::new(),
            own_classes: HashSet::new(),
            global_tys: Vec::new(),
            st: State::new(HashMap::new()),
            fn_overloads: HashMap::new(),
            method_ovl: HashSet::new(),
            notes: HashMap::new(),
            method_variants: HashMap::new(),
            uses_asm: false,
            null_scalar_ok: false,
            json_hint: None,
            null_discard: false,
            bounds_done: HashSet::new(),
        };
        ck.values = items.structs.iter().filter(|s| s.is_value).map(|s| s.name.clone()).collect();
        let (_free_ovl, meth_ovl) = overload::overloaded_names(&items);
        ck.method_ovl = meth_ovl;

        ck.own_classes = items.structs.iter().map(|s| (&s.name, s.line)).chain(items.classes.iter().map(|s| (&s.name, s.line))).filter(|s| s.1 >> 20 != 1).map(|s| s.0.clone()).collect();
        let boxes = boxes::object_classes(&items);
        for s in items.structs {
            if let Err(e) = ck.check_type_name_free(&s.name, s.line, s.col) {
                diag::report(e);
                continue;
            }
            for (f, n) in s.fields.iter().zip(s.notes) {
                if n.default.is_some() || n.json.is_some() {
                    ck.notes.insert((s.name.clone(), f.0.clone()), n);
                }
            }
            ck.adts.insert(
                s.name.clone(),
                Rc::new(AdtDecl { name: s.name, generics: s.generics, kind: AdtKind::Struct(s.fields) }),
            );
        }
        let enum_files: HashMap<String, usize> = items.enums.iter().map(|e| (e.name.clone(), crate::error::file_of(e.line))).collect();
        for e in items.enums {
            if let Err(err) = ck.check_type_name_free(&e.name, e.line, e.col) {
                diag::report(err);
                continue;
            }
            if e.name == "Option" || e.name == "Result" {
                for (i, v) in e.variants.iter().enumerate() {
                    ck.global_variants.insert(v.name.clone(), (e.name.clone(), i));
                }
            }
            for v in e.variants.iter().filter(|v| v.json.is_some()) {
                ck.notes.insert((e.name.clone(), v.name.clone()), FieldNote { default: None, json: v.json.clone() });
            }
            ck.adts.insert(
                e.name.clone(),
                Rc::new(AdtDecl { name: e.name, generics: e.generics, kind: AdtKind::Enum(e.variants) }),
            );
        }
        // a value whose name is unique can be used without its enum, and in the file of its enum
        // also when other files have one of that name
        let mut seen: HashMap<String, Vec<(String, usize)>> = HashMap::new();
        for (en, d) in &ck.adts {
            if let AdtKind::Enum(vs) = &d.kind {
                for (i, v) in vs.iter().enumerate() {
                    seen.entry(v.name.clone()).or_default().push((en.clone(), i));
                }
            }
        }
        for (name, mut v) in seen {
            if ck.global_variants.contains_key(&name) {
                continue;
            }
            if v.len() == 1 {
                ck.global_variants.insert(name, v.remove(0));
                continue;
            }
            v.sort();
            let mut near: HashMap<usize, Vec<usize>> = HashMap::new();
            for (k, x) in v.iter().enumerate() {
                near.entry(enum_files[&x.0]).or_default().push(k);
            }
            for (file, ks) in near {
                if let [k] = ks[..] {
                    ck.near_variants.insert((file, name.clone()), v[k].clone());
                }
            }
            ck.unclear_variants.insert(name, v.into_iter().map(|x| x.0).collect());
        }
        for i in items.interfaces {
            if let Err(e) = ck.add_interface(i) {
                diag::report(e);
            }
        }
        let class_items = items.classes.clone();
        for c in items.classes {
            if let Err(e) = ck.add_class(c) {
                diag::report(e);
            }
        }
        for c in boxes {
            if let Err(e) = ck.add_class(c) {
                diag::report(e);
            }
        }
        for f in items.fns {
            if let Some(&prev) = ck.free_fns.get(&f.name) {
                let sig = overload::sig_text(&f);
                let others = ck.fn_overloads.get(&f.name).cloned().unwrap_or_else(|| vec![prev]);
                if others.iter().any(|&d| overload::sig_text(&ck.fns[d].item) == sig) {
                    diag::report(FireflyError::new(f.line, f.col, format!("function '{}' is defined twice", f.name)));
                    continue;
                }
                let id = ck.fns.len();
                let mut all = others;
                all.push(id);
                ck.fn_overloads.insert(f.name.clone(), all);
                let generics = f.generics.clone();
                let is_prelude = (f.line >> 20) == 1;
                ck.fns.push(FnDecl { item: Rc::new(f), impl_id: None, n_impl_generics: 0, generics, is_prelude });
                continue;
            }
            let id = ck.fns.len();
            ck.free_fns.insert(f.name.clone(), id);
            let generics = f.generics.clone();
            let is_prelude = (f.line >> 20) == 1;
            ck.fns.push(FnDecl { item: Rc::new(f), impl_id: None, n_impl_generics: 0, generics, is_prelude });
        }
        for im in items.impls {
            if let Err(e) = ck.add_impl(im) {
                diag::report(e);
            }
        }
        if let Err(e) = ck.register_units(items.units) {
            diag::report(e);
        }
        ck.links = items.links.clone();
        ck.c_structs = items.c_structs.iter().cloned().collect();
        for x in items.externs {
            if ck.externs.contains_key(&x.item.name) {
                diag::report(FireflyError::new(x.item.line, x.item.col, format!("extern function '{}' is declared twice", x.item.name)));
                continue;
            }
            ck.externs.insert(x.item.name.clone(), ck.extern_items.len());
            ck.extern_items.push(x);
        }
        for c in items.consts {
            if ck.consts.contains_key(&c.name) {
                diag::report(FireflyError::new(c.line, c.col, format!("constant '{}' is defined twice", c.name)));
                continue;
            }
            ck.consts.insert(c.name.clone(), c);
        }
        for c in &class_items {
            if let Err(e) = ck.check_field_init(c) {
                diag::report(e);
            }
        }
        Ok(ck)
    }

    fn named_te(name: &str, args: Vec<TypeExpr>, line: u32, col: u32) -> TypeExpr {
        TypeExpr { kind: TyKind::Named(name.to_string(), args), line, col }
    }

    fn add_interface(&mut self, i: InterfaceItem) -> Result<()> {
        self.check_type_name_free(&i.name, i.line, i.col)?;
        let id = self.class_ids.len() as i64 + 1;
        self.class_ids.insert(i.name.clone(), id);
        self.adts.insert(
            i.name.clone(),
            Rc::new(AdtDecl { name: i.name.clone(), generics: i.generics.clone(), kind: AdtKind::Interface(IfaceDecl { extends: i.extends.clone() }) }),
        );
        let self_args: Vec<TypeExpr> = i.generics.iter().map(|g| Self::named_te(&g.name, vec![], i.line, i.col)).collect();
        let self_ty = Self::named_te(&i.name, self_args, i.line, i.col);
        self.class_impl.insert(i.name.clone(), self.impls.len());
        self.add_impl(ImplItem { generics: i.generics, self_ty, methods: i.methods, line: i.line, col: i.col })
    }

    fn add_class(&mut self, c: ClassItem) -> Result<()> {
        self.check_type_name_free(&c.name, c.line, c.col)?;
        let id = self.class_ids.len() as i64 + 1;
        self.class_ids.insert(c.name.clone(), id);
        // constructors: [super(...)] ; field initialisers ; body   (or `this(...)` to delegate)
        let (line, col) = (c.line, c.col);
        let mut ctor_list: Vec<FnItem> = c.ctors.clone();
        if ctor_list.is_empty() {
            ctor_list.push(FnItem {
                mods: Mods::default(),
                name: "__init".into(),
                generics: vec![],
                params: vec![ParamItem { name: "self".into(), ty: None, default: None, variadic: false, line, col }],
                ret: Self::named_te("void", vec![], line, col),
                body: Some(vec![]),
                line,
                col,
            });
        }
        let mut built_ctors: Vec<FnItem> = Vec::new();
        for (ci, mut ctor) in ctor_list.into_iter().enumerate() {
            ctor.name = if ci == 0 { "__init".into() } else { format!("__init{ci}") };
            let mut body = ctor.body.take().unwrap_or_default();
            let mut stmts: Vec<Stmt> = Vec::new();
            let delegates = matches!(
                body.first().map(|s| &s.kind),
                Some(StmtKind::Expr(Expr { kind: ExprKind::Call { callee, .. }, .. })) if matches!(&callee.kind, ExprKind::Ident(n) if n == "self")
            );
            if delegates {
                stmts.push(body.remove(0));
            } else {
                let explicit_super = matches!(
                    body.first().map(|s| &s.kind),
                    Some(StmtKind::Expr(Expr { kind: ExprKind::Call { callee, .. }, .. })) if matches!(callee.kind, ExprKind::Super)
                );
                if explicit_super {
                    stmts.push(body.remove(0));
                } else if c.parent.is_some() {
                    let sup = Expr { kind: ExprKind::Super, line, col };
                    let call = Expr { kind: ExprKind::Call { callee: Box::new(sup), args: vec![] }, line, col };
                    stmts.push(Stmt { kind: StmtKind::Expr(call), line, col });
                }
                for f in &c.fields {
                    if let Some(init) = &f.init {
                        let selfe = Expr { kind: ExprKind::Ident("self".into()), line: f.line, col: f.col };
                        let target = Expr { kind: ExprKind::Field(Box::new(selfe), f.name.clone()), line: f.line, col: f.col };
                        stmts.push(Stmt { kind: StmtKind::Assign { target, op: None, value: init.clone() }, line: f.line, col: f.col });
                    }
                }
            }
            stmts.extend(body);
            ctor.body = Some(stmts);
            built_ctors.push(ctor);
        }
        for f in c.fields.iter().filter(|f| !f.is_static && (f.init.is_some() || f.json.is_some())) {
            self.notes.insert((c.name.clone(), f.name.clone()), FieldNote { default: f.init.clone(), json: f.json.clone() });
        }
        let generic_free = c.generics.is_empty();
        let self_args: Vec<TypeExpr> = c.generics.iter().map(|g| Self::named_te(&g.name, vec![], line, col)).collect();
        let self_ty = Self::named_te(&c.name, self_args, line, col);
        let mut methods = c.methods.clone();
        methods.extend(built_ctors);
        self.adts.insert(
            c.name.clone(),
            Rc::new(AdtDecl {
                name: c.name.clone(),
                generics: c.generics.clone(),
                kind: AdtKind::Class(ClassDecl {
                    fields: c.fields.clone(),
                    parent: c.parent.clone(),
                    interfaces: c.interfaces.clone(),
                    is_abstract: c.is_abstract,
                    is_final: c.is_final,
                    generic_free,
                    line,
                    col,
                }),
            }),
        );
        self.class_impl.insert(c.name.clone(), self.impls.len());
        self.add_impl(ImplItem { generics: c.generics, self_ty, methods, line, col })
    }

    fn check_type_name_free(&self, name: &str, line: u32, col: u32) -> Result<()> {
        if BUILTIN_TYPE_NAMES.contains(&name) {
            return err(line, col, format!("'{name}' is a built-in type name"));
        }
        if self.adts.contains_key(name) {
            return err(line, col, format!("type '{name}' is defined twice"));
        }
        Ok(())
    }

    fn add_impl(&mut self, im: ImplItem) -> Result<()> {
        let impl_id = self.impls.len();
        let is_prelude = (im.line >> 20) == 1;
        let mut methods: HashMap<String, usize> = HashMap::new();
                for mut m in im.methods {
            if self.method_ovl.contains(&m.name) && !m.name.starts_with("__init") {
                let mangled = format!("{}#{}", m.name, overload::sig_text(&m));
                let v = self.method_variants.entry(m.name.clone()).or_default();
                if !v.contains(&mangled) {
                    v.push(mangled.clone());
                }
                m.name = mangled;
            }
            if methods.contains_key(&m.name) {
                return err(m.line, m.col, format!("method '{}' is defined twice", overload::pretty_name(&m.name)));
            }
            let id = self.fns.len();
            let mut generics = im.generics.clone();
            generics.extend(m.generics.iter().cloned());
            methods.insert(m.name.clone(), id);
            self.fns.push(FnDecl {
                item: Rc::new(m),
                impl_id: Some(impl_id),
                n_impl_generics: im.generics.len(),
                generics,
                is_prelude,
            });
        }
        let of = match &im.self_ty.kind {
            TyKind::Named(n, _) if !im.generics.iter().any(|g| g.name == *n) => Some(n),
            _ => None,
        };
        for name in methods.keys() {
            let v = &mut self.impls_with.entry(name.clone()).or_default()[!is_prelude as usize];
            v.all.push(impl_id);
            match of {
                Some(n) => v.named.entry(n.clone()).or_default().push(impl_id),
                None => v.other.push(impl_id),
            }
        }
        self.impls.push(ImplDecl {
            generics: im.generics,
            self_ty: im.self_ty,
            methods,
        });
        Ok(())
    }

    // --------------------------------------------------------- inference

    pub fn fresh(&mut self) -> Ty {
        let id = self.st.vars.len() as u32;
        self.st.vars.push(None);
        Ty::Var(id)
    }

    pub fn shallow(&self, t: &Ty) -> Ty {
        let mut t = t.clone();
        while let Ty::Var(v) = t {
            match &self.st.vars[v as usize] {
                Some(b) => t = b.clone(),
                None => break,
            }
        }
        // `int?`: a reference to a cell (see nulls.rs)
        if let Ty::Nullable(x) = &t {
            let x = self.shallow(x);
            if self.is_scalar(&x) {
                return Ty::Nullable(Box::new(cell_ty(x)));
            }
        }
        t
    }

    pub fn deep(&self, t: &Ty) -> Ty {
        match self.shallow(t) {
            Ty::Array(x) => Ty::Array(Box::new(self.deep(&x))),
            Ty::List(x) => Ty::List(Box::new(self.deep(&x))),
            Ty::Map(k, v) => Ty::Map(Box::new(self.deep(&k)), Box::new(self.deep(&v))),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(|x| self.deep(x)).collect()),
            Ty::Fn(ps, r) => Ty::Fn(ps.iter().map(|x| self.deep(x)).collect(), Box::new(self.deep(&r))),
            Ty::Adt(n, args) => Ty::Adt(n, args.iter().map(|x| self.deep(x)).collect()),
            Ty::Nullable(x) => Ty::Nullable(Box::new(self.deep(&x))),
            other => other,
        }
    }

    fn occurs(&self, v: u32, t: &Ty) -> bool {
        match self.shallow(t) {
            Ty::Var(w) => v == w,
            Ty::Array(x) | Ty::List(x) | Ty::Nullable(x) => self.occurs(v, &x),
            Ty::Map(k, x) => self.occurs(v, &k) || self.occurs(v, &x),
            Ty::Tuple(ts) => ts.iter().any(|x| self.occurs(v, x)),
            Ty::Fn(ps, r) => ps.iter().any(|x| self.occurs(v, x)) || self.occurs(v, &r),
            Ty::Adt(_, args) => args.iter().any(|x| self.occurs(v, x)),
            _ => false,
        }
    }

    pub fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let a = self.shallow(a);
        let b = self.shallow(b);
        match (a, b) {
            (Ty::Var(x), Ty::Var(y)) if x == y => true,
            (Ty::Var(x), t) | (t, Ty::Var(x)) => {
                if t == Ty::Never {
                    return true;
                }
                if self.occurs(x, &t) {
                    return false;
                }
                self.st.vars[x as usize] = Some(t);
                self.st.bound.push(x);
                true
            }
            (Ty::Never, _) | (_, Ty::Never) => true,
            (Ty::Array(x), Ty::Array(y)) | (Ty::List(x), Ty::List(y)) => self.unify(&x, &y),
            (Ty::Nullable(x), Ty::Nullable(y)) => self.unify(&uncell(*x), &uncell(*y)),
            (Ty::Map(k1, v1), Ty::Map(k2, v2)) => self.unify(&k1, &k2) && self.unify(&v1, &v2),
            (Ty::Tuple(a), Ty::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| self.unify(x, y))
            }
            (Ty::Fn(p1, r1), Ty::Fn(p2, r2)) => {
                p1.len() == p2.len() && p1.iter().zip(p2.iter()).all(|(x, y)| self.unify(x, y)) && self.unify(&r1, &r2)
            }
            (Ty::Adt(n1, a1), Ty::Adt(n2, a2)) => {
                n1 == n2 && a1.len() == a2.len() && a1.iter().zip(a2.iter()).all(|(x, y)| self.unify(x, y))
            }
            (x, y) => x == y,
        }
    }

    /// What is known about the type variables now, for `undo`.
    pub fn mark(&self) -> (usize, usize) {
        (self.st.vars.len(), self.st.bound.len())
    }

    /// Forget the variables made since `mark`, and what was found out about the older ones.
    pub fn undo(&mut self, (vars, bound): (usize, usize)) {
        self.st.vars.truncate(vars);
        for v in self.st.bound.drain(bound..) {
            if let Some(x) = self.st.vars.get_mut(v as usize) {
                *x = None;
            }
        }
    }

    /// Unify, undoing any partial bindings on failure.
    pub fn try_unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let mark = self.mark();
        if self.unify(a, b) {
            true
        } else {
            self.undo(mark);
            false
        }
    }

    // ------------------------------------------------------------- types

    pub fn resolve_ty(&mut self, te: &TypeExpr) -> Result<Ty> {
        match &te.kind {
            TyKind::Infer => Ok(self.fresh()),
            TyKind::Unit(f) => self.resolve_unit_type(f, te.line, te.col),
            TyKind::Array(inner) => Ok(Ty::Array(Box::new(self.resolve_ty(inner)?))),
            TyKind::Tuple(ts) => {
                let mut out = Vec::new();
                for t in ts {
                    out.push(self.resolve_ty(t)?);
                }
                Ok(Ty::Tuple(out))
            }
            TyKind::Fn(ps, r) => {
                let mut out = Vec::new();
                for t in ps {
                    out.push(self.resolve_ty(t)?);
                }
                Ok(Ty::Fn(out, Box::new(self.resolve_ty(r)?)))
            }
            TyKind::Named(name, args) => {
                if args.is_empty() {
                    if let Some(t) = self.st.env.get(name) {
                        return Ok(t.clone());
                    }
                }
                let mut targs = Vec::new();
                for a in args {
                    targs.push(self.resolve_ty(a)?);
                }
                let need = |n: usize, targs: &Vec<Ty>| -> Result<()> {
                    if targs.len() != n {
                        err(te.line, te.col, format!("type '{name}' takes {n} type argument(s), but {} were given", targs.len()))
                    } else {
                        Ok(())
                    }
                };
                match name.as_str() {
                    "int" => {
                        need(0, &targs)?;
                        Ok(Ty::Int)
                    }
                    "float" => {
                        need(0, &targs)?;
                        Ok(Ty::Float)
                    }
                    "bool" => {
                        need(0, &targs)?;
                        Ok(Ty::Bool)
                    }
                    "string" => {
                        need(0, &targs)?;
                        Ok(Ty::Str)
                    }
                    "void" => {
                        need(0, &targs)?;
                        Ok(Ty::Void)
                    }
                    "char" => {
                        need(0, &targs)?;
                        Ok(Ty::Char)
                    }
                    "f32" => {
                        need(0, &targs)?;
                        Ok(Ty::F32)
                    }
                    "f64" => {
                        need(0, &targs)?;
                        Ok(Ty::Float)
                    }
                    "i64" => {
                        need(0, &targs)?;
                        Ok(Ty::Int)
                    }
                    n if Sk::from_name(n).is_some() => {
                        need(0, &targs)?;
                        Ok(Ty::Sized(Sk::from_name(n).unwrap()))
                    }
                    "List" => {
                        need(1, &targs)?;
                        Ok(Ty::List(Box::new(targs.remove(0))))
                    }
                    "?" => self.nullable_of(targs.remove(0), te.line, te.col),
                    "Map" => {
                        need(2, &targs)?;
                        let v = targs.pop().unwrap();
                        let k = targs.pop().unwrap();
                        Ok(Ty::Map(Box::new(k), Box::new(v)))
                    }
                    _ => {
                        if let Some(d) = self.adts.get(name).cloned() {
                            need(d.generics.len(), &targs)?;
                            for t in targs.iter_mut().filter(|t| **t == Ty::Void) {
                                *t = Ty::Bool; // `void f() throws` and `Thread<void>` hold a bool internally
                            }
                            Ok(Ty::Adt(name.clone(), targs))
                        } else {
                            err(te.line, te.col, format!("unknown type '{name}'{}", self.hint_type(name)))
                        }
                    }
                }
            }
        }
    }

    pub fn with_env<T>(&mut self, env: HashMap<String, Ty>, f: impl FnOnce(&mut Self) -> T) -> T {
        let old = std::mem::replace(&mut self.st.env, env);
        let r = f(self);
        self.st.env = old;
        r
    }

    /// Field / payload types of an ADT type (its arguments may contain variables).
    pub fn adt_info(&mut self, ty: &Ty) -> Result<AdtInfo> {
        let Ty::Adt(name, args) = ty else { panic!("adt_info on non-ADT {ty:?}") };
        let decl = self.adts.get(name).cloned().expect("known ADT");
        let mut env = HashMap::new();
        for (g, a) in decl.generics.iter().zip(args) {
            env.insert(g.name.clone(), a.clone());
        }
        self.with_env(env, |s| match &decl.kind {
            AdtKind::Struct(fields) => {
                let mut out = Vec::new();
                for (n, te) in fields {
                    out.push((n.clone(), s.resolve_ty(te)?));
                }
                Ok(AdtInfo::Struct { name: name.clone(), fields: out })
            }
            AdtKind::Class(cd) => {
                let mut out = vec![("__vt".to_string(), Ty::Int)];
                if let Some(pte) = &cd.parent {
                    let pty = s.resolve_ty(pte)?;
                    if let AdtInfo::Struct { fields, .. } = s.adt_info(&pty)? {
                        out.extend(fields.into_iter().skip(1));
                    }
                }
                for f in &cd.fields {
                    out.push((f.name.clone(), s.resolve_ty(&f.ty)?));
                }
                Ok(AdtInfo::Struct { name: name.clone(), fields: out })
            }
            AdtKind::Interface(_) => Ok(AdtInfo::Struct { name: name.clone(), fields: vec![("__vt".to_string(), Ty::Int)] }),
            AdtKind::Enum(vs) => {
                let mut out = Vec::new();
                for v in vs {
                    let mut fs = Vec::new();
                    for te in &v.fields {
                        fs.push(s.resolve_ty(te)?);
                    }
                    out.push((v.name.clone(), fs));
                }
                Ok(AdtInfo::Enum { name: name.clone(), variants: out })
            }
        })
    }

    pub fn fresh_adt(&mut self, name: &str) -> Ty {
        let n = self.adts[name].generics.len();
        let args = (0..n).map(|_| self.fresh()).collect();
        Ty::Adt(name.to_string(), args)
    }

    // ------------------------------------------------------- impl lookup

    /// Try to match impl `impl_id` against `ty`; on success returns the impl's type arguments.
    fn match_impl(&mut self, impl_id: usize, ty: &Ty) -> Option<Vec<Ty>> {
        let mark = self.mark();
        let generics = self.impls[impl_id].generics.clone();
        let vars: Vec<Ty> = generics.iter().map(|_| self.fresh()).collect();
        let mut env = HashMap::new();
        for (g, v) in generics.iter().zip(&vars) {
            env.insert(g.name.clone(), v.clone());
        }
        let te = self.impls[impl_id].self_ty.clone();
        let pat = self.with_env(env, |s| s.resolve_ty(&te));
        let ok = match pat {
            Ok(p) => self.unify(&p, ty),
            Err(_) => false,
        };
        if ok {
            Some(vars)
        } else {
            self.undo(mark);
            None
        }
    }

    /// Method lookup by name; for an overloaded name without an exact entry, the overload with
    /// the fewest parameters (callers with arguments use `pick_method` instead).
    pub fn find_method(&mut self, ty: &Ty, name: &str) -> Option<(usize, Vec<Ty>)> {
        if let Some(r) = self.find_method_exact(ty, name) {
            return Some(r);
        }
        if self.method_variants.contains_key(name) {
            let cands = self.method_cands(ty, name);
            let mut best: Option<(usize, Vec<Ty>)> = None;
            for c in cands {
                if best.as_ref().map_or(true, |b| self.fns[c.0].item.params.len() < self.fns[b.0].item.params.len()) {
                    best = Some(c);
                }
            }
            return best;
        }
        None
    }

    pub fn find_method_exact(&mut self, ty: &Ty, name: &str) -> Option<(usize, Vec<Ty>)> {
        self.own_method(ty, name).or_else(|| self.find_method_inherited(ty, name))
    }

    /// The method `name` of an `impl` for `ty` itself. When the library and the program both have
    /// one, each uses its own.
    pub fn own_method(&mut self, ty: &Ty, name: &str) -> Option<(usize, Vec<Ty>)> {
        let ty = self.shallow(ty);
        let head = match &ty {
            Ty::Adt(n, _) => Some(n.as_str()),
            Ty::List(_) => Some("List"),
            Ty::Map(..) => Some("Map"),
            Ty::Str => Some("string"),
            _ => None,
        };
        let first = !self.st.in_std as usize;
        for which in [first, 1 - first] {
            let Some(v) = self.impls_with.get(name).map(|v| &v[which]) else { return None };
            let mut found = match head {
                Some(h) => v.named.get(h).into_iter().flatten().chain(&v.other).copied().collect(),
                None => v.all.clone(),
            };
            found.sort();
            for i in found {
                if let Some(vars) = self.match_impl(i, &ty) {
                    return Some((self.impls[i].methods[name], vars));
                }
            }
        }
        None
    }

    /// Instantiate a declaration's signature with the impl's type arguments and fresh variables
    /// for its own generics. Returns (all type args, parameter types incl. self, return type).
    pub fn decl_sig(&mut self, decl: usize, impl_vars: Vec<Ty>) -> Result<(Vec<Ty>, Vec<Ty>, Ty)> {
        let generics = self.fns[decl].generics.clone();
        let mut targs = impl_vars;
        while targs.len() < generics.len() {
            let v = self.fresh();
            targs.push(v);
        }
        let item = self.fns[decl].item.clone();
        let impl_id = self.fns[decl].impl_id;
        let mut env = HashMap::new();
        for (g, t) in generics.iter().zip(&targs) {
            env.insert(g.name.clone(), t.clone());
        }
        let self_te = impl_id.map(|i| self.impls[i].self_ty.clone());
        let r = self.with_env(env, |s| -> Result<(Vec<Ty>, Ty)> {
            if let Some(te) = &self_te {
                let st = s.resolve_ty(te)?;
                s.st.env.insert("Self".into(), st);
            }
            let mut ps = Vec::new();
            for p in &item.params {
                match &p.ty {
                    Some(te) => ps.push(s.resolve_ty(te)?),
                    None => match s.st.env.get("Self") {
                        Some(t) => ps.push(t.clone()),
                        None => return err(p.line, p.col, "`self` is only allowed in methods"),
                    },
                }
            }
            let ret = s.resolve_ty(&item.ret)?;
            Ok((ps, ret))
        })?;
        Ok((targs, r.0, r.1))
    }

    // ------------------------------------------------------- instances

    pub fn instance(&mut self, decl: usize, targs: Vec<Ty>) -> usize {
        let key = (decl, targs.clone());
        if let Some(&i) = self.inst.get(&key) {
            return i;
        }
        let idx = self.funcs.len();
        self.funcs.push(None);
        self.inst.insert(key, idx);
        self.queue.push((decl, targs, idx));
        idx
    }

    fn check_instance(&mut self, decl: usize, targs: Vec<Ty>, idx: usize) -> Result<()> {
        let item = self.fns[decl].item.clone();
        let generics = self.fns[decl].generics.clone();
        let impl_id = self.fns[decl].impl_id;
        let n_errors = diag::count();
        let dname = diag::display_name(self, decl);
        diag::begin_fn(&dname);
        let mut env = HashMap::new();
        for (g, t) in generics.iter().zip(&targs) {
            env.insert(g.name.clone(), t.clone());
        }
        self.st = State::new(env);
        self.st.in_std = item.line >> 20 == 1;
        if let Some(i) = impl_id {
            let te = self.impls[i].self_ty.clone();
            let st = self.resolve_ty(&te)?;
            self.st.env.insert("Self".into(), st);
        }
        // bounds on type parameters (normally already checked at the call site, see bounds.rs)
        self.check_bound_names(&generics)?;
        self.check_decl_bounds(decl, &targs, item.line)?;
        let ret = self.resolve_ty(&item.ret)?;
        let mut ctx = FnCtx::new(ret.clone(), false);
        ctx.throws_inner = self.is_throws_ty(&ret);
        ctx.throws_void = matches!(&item.ret.kind, TyKind::Named(n, a) if n == "__Throws" && matches!(&a[0].kind, TyKind::Named(v, _) if v == "void"));
        let mut params = Vec::new();
        for p in &item.params {
            let ty = match &p.ty {
                Some(te) => self.resolve_ty(te)?,
                None => match self.st.env.get("Self") {
                    Some(t) => t.clone(),
                    None => return err(p.line, p.col, "`self` is only allowed in methods"),
                },
            };
            if ctx.scopes[0].contains_key(&p.name) {
                return err(p.line, p.col, format!("parameter '{}' is declared twice", p.name));
            }
            let id = ctx.var_tys.len();
            ctx.var_tys.push(ty);
            ctx.scopes[0].insert(p.name.clone(), id);
            ctx.var_names.insert(id, p.name.clone());
            params.push(id);
        }
        self.st.ctxs.push(ctx);
        let body_ast = item.body.as_ref().expect("instantiated functions have bodies");
        let mut body = self.check_stmts(body_ast)?;
        if self.ctx().throws_void && !returns_stmts(&body) {
            let v = self.wrap_val(TExpr { kind: TK::Bool(true), ty: Ty::Bool, line: item.line }, &ret, item.line);
            body.push(TStmt::Return(Some(v)));
        }
        let ctx = self.st.ctxs.pop().unwrap();
        if diag::count() > n_errors {
            // errors were reported inside the body: skip the checks that would only cascade
            return Ok(());
        }
        diag::note_fn(idx, Some(&dname), item.line, &ctx);
        if ret != Ty::Void && !returns_stmts(&body) {
            return err(
                item.line,
                item.col,
                format!("function '{}' may reach its end without returning a {} value", item.name, ret.display()),
            );
        }
        let mut name = item.name.clone();
        if !targs.is_empty() {
            name.push_str(&format!("<{}>", targs.iter().map(|t| t.display()).collect::<Vec<_>>().join(",")));
        }
        let f = TFunc { name, params, ret, body, var_tys: ctx.var_tys };
        self.finish_job(idx, f)
    }

    fn check_main(&mut self, stmts: &[Stmt], idx: usize) -> Result<()> {
        self.st = State::new(HashMap::new());
        let mut mc = FnCtx::new(Ty::Void, false);
        mc.is_main = true;
        self.st.ctxs.push(mc);
        let n_errors = diag::count();
        diag::begin_fn("main");
        let body = self.check_stmts_noscope(stmts)?;
        let ctx = self.st.ctxs.pop().unwrap();
        if diag::count() > n_errors {
            return Ok(());
        }
        diag::note_fn(idx, Some("main"), stmts.iter().map(|s| s.line).find(|l| (l >> 20) != 1).unwrap_or(0), &ctx);
        let f = TFunc { name: "__main".into(), params: vec![], ret: Ty::Void, body, var_tys: ctx.var_tys };
        self.finish_job(idx, f)?;
        // top-level variables are typed by main's inference state: resolve them before it goes
        for k in 0..self.global_tys.len() {
            self.global_tys[k] = self.deep(&self.global_tys[k]);
        }
        Ok(())
    }

    /// Resolve inference variables, lower deferred nodes, and store the function.
    fn finish_job(&mut self, idx: usize, mut f: TFunc) -> Result<()> {
        self.zonk_func(&mut f)?;
        self.funcs[idx] = Some(f);
        let lambdas = std::mem::take(&mut self.st.lambdas);
        for l in lambdas {
            let mut lf = self.funcs[l].take().expect("lambda body");
            self.zonk_func(&mut lf)?;
            self.funcs[l] = Some(lf);
        }
        Ok(())
    }

    // ------------------------------------------------------------ scopes

    pub fn ctx(&mut self) -> &mut FnCtx {
        self.st.ctxs.last_mut().expect("function context")
    }

    pub fn push_scope(&mut self) {
        let c = self.ctx();
        c.scopes.push(HashMap::new());
        let n = c.narrowed.clone();
        c.narrow_saved.push(n);
    }
    pub fn pop_scope(&mut self) {
        let c = self.ctx();
        c.scopes.pop();
        // what the block found out ends with it; what it assigned null to stays unknown
        if let Some(n) = c.narrow_saved.pop() {
            let after = std::mem::replace(&mut c.narrowed, n);
            c.narrowed.retain(|id| after.contains(id));
        }
    }

    pub fn new_var(&mut self, ty: Ty) -> usize {
        let c = self.ctx();
        c.var_tys.push(ty);
        c.var_tys.len() - 1
    }

    pub fn declare(&mut self, name: &str, ty: Ty, line: u32, col: u32) -> Result<usize> {
        let c = self.ctx();
        if c.scopes.last().unwrap().contains_key(name) {
            return err(line, col, format!("'{name}' is already declared in this scope"));
        }
        let id = self.new_var(ty);
        self.ctx().scopes.last_mut().unwrap().insert(name.to_string(), id);
        self.ctx().var_names.insert(id, name.to_string());
        Ok(id)
    }

    /// Find a variable, threading captures through enclosing lambdas.
    pub fn lookup_var(&mut self, name: &str) -> Option<(usize, Ty)> {
        let top = self.st.ctxs.len() - 1;
        let mut found = None;
        for l in (0..=top).rev() {
            let c = &self.st.ctxs[l];
            if let Some(id) = c.scopes.iter().rev().find_map(|s| s.get(name).copied()) {
                found = Some((l, id));
                break;
            }
            if let Some(&id) = c.cap_names.get(name) {
                found = Some((l, id));
                break;
            }
        }
        let (l, mut id) = found?;
        let ty = self.st.ctxs[l].var_tys[id].clone();
        let ty = self.narrowed_ty(l, id, ty);
        let boxed = self.st.ctxs[l].boxed.contains(&id);
        let narrowed = self.st.ctxs[l].narrowed.contains(&id);
        for j in l + 1..=top {
            let c = &mut self.st.ctxs[j];
            let new_id = c.var_tys.len();
            c.var_tys.push(ty.clone());
            c.captures.push(Capture { outer_id: id, local_id: new_id, ty: ty.clone() });
            c.cap_names.insert(name.to_string(), new_id);
            c.captured_ids.insert(new_id);
            if boxed {
                c.boxed.insert(new_id);
            }
            if narrowed {
                c.narrowed.insert(new_id);
            }
            id = new_id;
        }
        Some((id, ty))
    }
}

/// Does executing these statements always end in a `return` (or a diverging call)?
pub fn returns_stmts(stmts: &[TStmt]) -> bool {
    stmts.iter().any(returns_stmt)
}

fn returns_stmt(s: &TStmt) -> bool {
    match s {
        TStmt::Return(_) => true,
        TStmt::Expr(e) => returns_expr(e),
        TStmt::While(c, body) => matches!(c.kind, TK::Bool(true)) && !has_break(body),
        _ => false,
    }
}

pub fn returns_expr(e: &TExpr) -> bool {
    if e.ty == Ty::Never {
        return true;
    }
    match &e.kind {
        TK::If(_, a, b) => returns_expr(a) && returns_expr(b),
        TK::Match { arms, .. } => !arms.is_empty() && arms.iter().all(|a| returns_expr(&a.body)),
        TK::Block(stmts, v) => returns_stmts(stmts) || returns_expr(v),
        _ => false,
    }
}

fn has_break(stmts: &[TStmt]) -> bool {
    stmts.iter().any(|s| match s {
        TStmt::Break | TStmt::BreakN(_) => true,
        TStmt::Expr(e) => expr_has_break(e),
        _ => false,
    })
}

fn expr_has_break(e: &TExpr) -> bool {
    match &e.kind {
        TK::If(_, a, b) => expr_has_break(a) || expr_has_break(b),
        TK::Match { arms, .. } => arms.iter().any(|a| expr_has_break(&a.body)),
        TK::Block(stmts, v) => has_break(stmts) || expr_has_break(v),
        _ => false,
    }
}

/// Entry point: check a parsed program (prelude and imports already merged).
pub fn check_program(prog: Program_) -> Result<crate::hir::Program> {
    check_program_all(prog).map_err(|mut es| es.remove(0))
}

/// Check a program and return every independent error (sorted by position) when it is invalid.
pub fn check_program_all(prog: Program_) -> std::result::Result<crate::hir::Program, Vec<FireflyError>> {
    collect_errors(|| check_program_with(prog, None, None).map(|(p, _)| p))
}

/// Run a checking job, returning everything it reported (see diag.rs) when it fails.
fn collect_errors<T>(f: impl FnOnce() -> Result<T>) -> std::result::Result<T, Vec<FireflyError>> {
    diag::reset();
    // after an error is recorded, checking continues on partial state: should that ever trip an
    // internal assertion, the errors already found are still reported (and the panic is quiet)
    let prev: std::sync::Arc<dyn Fn(&std::panic::PanicHookInfo) + Send + Sync> = std::panic::take_hook().into();
    let p2 = prev.clone();
    std::panic::set_hook(Box::new(move |info| {
        if diag::count() == 0 {
            p2(info)
        }
    }));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    let _ = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| prev(info)));
    let mut errs = diag::take_errors();
    match r {
        Ok(Ok(p)) if errs.is_empty() => return Ok(p),
        Ok(Ok(_)) => {}
        Ok(Err(e)) => errs.push(e),
        Err(panic) if errs.is_empty() => std::panic::resume_unwind(panic),
        Err(_) => {}
    }
    errs.retain(|e| !e.msg.is_empty());
    errs.sort_by_key(|e| (e.line, e.col));
    errs.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.msg == b.msg);
    if errs.is_empty() {
        errs.push(FireflyError::new(0, 0, "internal error: checking failed without a message"));
    }
    Err(errs)
}


/// What a REPL session keeps stable between inputs so objects made by earlier inputs stay
/// valid: virtual-method slot numbers and class ids (both baked into vtables).
#[derive(Default, Clone)]
pub struct ReplState {
    pub slots: Vec<(String, String)>,
    pub class_ids: HashMap<String, i64>,
}

/// REPL entry point: `prior` are the session's existing variables (name, type), which become
/// globals 0..n of the program (their storage is supplied by the caller); every variable the
/// program declares at top level becomes a new global. Returns the program and the names
/// visible afterwards with their global index (a redeclared name shadows its old global).
/// Every method of every class gets a vtable slot (an object may outlive the input that
/// created it and be called later); `rs` is updated on success.
pub fn check_program_repl(prog: Program_, prior: &[(String, Ty)], rs: &mut ReplState) -> Result<(crate::hir::Program, Vec<(String, usize)>)> {
    let (p, names) = collect_errors(|| check_program_with(prog, Some(prior), Some(rs))).map_err(|mut es| es.remove(0))?;
    let mut names: Vec<(String, usize)> = names.into_iter().collect();
    names.sort_by_key(|x| x.1);
    Ok((p, names))
}

fn check_program_with(mut prog: Program_, prior: Option<&[(String, Ty)]>, rs: Option<&mut ReplState>) -> Result<(crate::hir::Program, HashMap<String, usize>)> {
    // `static` fields become global variables named `Class__field`, initialised before main runs
    let mut pre: Vec<Stmt> = Vec::new();
    let mut statics: HashMap<(String, String), String> = HashMap::new();
    // Static fields of generic classes: a static whose type mentions a type parameter
    // (`static List<T> all`) exists once per instantiation (`Box<int>`, `Box<string>`, like C#);
    // one whose type does not (`static int made`) is a single global shared by all of them.
    let mut gstatics: HashMap<String, GStatic> = HashMap::new();
    for c in prog.items.classes.iter_mut() {
        let cname = c.name.clone();
        let gnames: Vec<String> = c.generics.iter().map(|g| g.name.clone()).collect();
        let mut synth = Vec::new();
        c.fields.retain(|f| {
            if !f.is_static {
                return true;
            }
            let mangled = format!("{cname}__{}", f.name);
            let kept = prior.map(|p| p.iter().any(|(n, _)| *n == mangled)).unwrap_or(false);
            if !gnames.is_empty() && te_mentions(&f.ty, &gnames) {
                let init = f.init.as_ref().map(|e| {
                    let m = format!("__static_init_{}", f.name);
                    let body = vec![Stmt { kind: StmtKind::Return(Some(e.clone())), line: f.line, col: f.col }];
                    let mods = crate::ast::Mods { is_static: true, ..Default::default() };
                    synth.push(crate::ast::FnItem { mods, name: m.clone(), generics: vec![], params: vec![], ret: f.ty.clone(), body: Some(body), line: f.line, col: f.col });
                    m
                });
                gstatics.insert(mangled.clone(), GStatic { class: cname.clone(), field: f.name.clone(), generics: gnames.clone(), ty: f.ty.clone(), init });
                statics.insert((cname.clone(), f.name.clone()), mangled);
                return false;
            }
            statics.insert((cname.clone(), f.name.clone()), mangled.clone());
            if kept {
                // REPL: the static already lives in the session; do not re-initialise it
                return false;
            }
            pre.push(Stmt { kind: StmtKind::Decl { ty: f.ty.clone(), name: mangled.clone(), init: f.init.clone() }, line: f.line, col: f.col });
            false
        });
        c.methods.extend(synth);
    }
    prog.main.splice(0..0, pre);
    let (mut gnames, shared) = crate::astwalk::analyse(&prog.items, &prog.main);
    gnames.extend(statics.values().cloned());
    if prior.is_some() {
        // REPL: every top-level variable persists between inputs
        for s in &prog.main {
            if let StmtKind::Decl { name, .. } = &s.kind {
                gnames.insert(name.clone());
            }
        }
    }
    let mut ck = Checker::new(prog.items)?;
    if let Some(prior) = prior {
        ck.repl = true;
        for (n, t) in prior {
            ck.globals.insert(n.clone(), ck.global_tys.len());
            ck.global_tys.push(t.clone());
        }
    }
    ck.statics = statics;
    ck.gstatics = gstatics;
    ck.global_names = gnames;
    ck.shared_vars = shared;

    if let Some(rs) = rs.as_deref() {
        // stable class ids and slot numbers across REPL inputs
        let mut next = rs.class_ids.values().max().copied().unwrap_or(0) + 1;
        let mut ids: Vec<(String, i64)> = ck.class_ids.iter().map(|(n, i)| (n.clone(), *i)).collect();
        ids.sort_by_key(|x| x.1);
        ck.class_ids = ids
            .into_iter()
            .map(|(n, _)| {
                let id = rs.class_ids.get(&n).copied().unwrap_or_else(|| {
                    next += 1;
                    next - 1
                });
                (n, id)
            })
            .collect();
        for (k, key) in rs.slots.iter().enumerate() {
            ck.slots.push(key.clone());
            ck.slot_ids.insert(key.clone(), k);
        }
    }
    if let Err(e) = ck.check_classes() {
        diag::report(e);
    }
    if rs.is_some() {
        for d in 0..ck.fns.len() {
            ck.virtual_slot(d);
        }
    }
    let main_idx = ck.funcs.len();
    ck.funcs.push(None);
    if let Err(e) = ck.check_main(&prog.main, main_idx) {
        diag::report(e);
    }

    if diag::wants_warnings() && ck.adts.contains_key("Server") {
        // `firefly check` also looks at functions that are given a server which nobody makes here
        ck.register_live(&Ty::Adt("Server".into(), vec![]));
    }

    // check every non-generic user function eagerly so errors in unused code surface
    for d in 0..ck.fns.len() {
        let decl = &ck.fns[d];
        if !decl.is_prelude && decl.generics.is_empty() && decl.item.body.is_some() {
            if decl.item.params.iter().any(|p| p.ty.is_none()) && decl.impl_id.is_none() {
                continue;
            }
            ck.instance(d, vec![]);
        }
    }
    loop {
        while let Some((decl, targs, idx)) = ck.queue.pop() {
            if let Err(e) = ck.check_instance(decl, targs, idx) {
                diag::report(e);
            }
        }
        if !ck.build_vtables() && ck.queue.is_empty() {
            break;
        }
    }

    if diag::count() > 0 {
        // errors were recorded: check_program_all reports them (this empty one is dropped)
        return Err(FireflyError::new(0, 0, ""));
    }
    if !ck.gstatic_inits.is_empty() {
        let inits = std::mem::take(&mut ck.gstatic_inits);
        if let Some(Some(m)) = ck.funcs.get_mut(main_idx) {
            m.body.splice(0..0, inits);
        }
    }
    let n_slots = ck.slots.len();
    let mut vtables = Vec::new();
    let mut live = ck.live_classes.clone();
    live.sort_by_cached_key(|t| (t.display(), format!("{t:?}")));
    for ty in live {
        let mut slots = ck.vtables.get(&ty).cloned().unwrap_or_default();
        slots.resize(n_slots, None);
        let ids = ck.class_id_list(&ty);
        vtables.push(crate::hir::VTable { ty, ids, slots });
    }
    let mut slot_single: Vec<Option<usize>> = vec![None; n_slots];
    for s in 0..n_slots {
        let mut set: Vec<usize> = vtables.iter().filter_map(|v| v.slots[s]).collect();
        set.sort();
        set.dedup();
        if set.len() == 1 {
            slot_single[s] = Some(set[0]);
        }
    }
    let globals: Vec<Ty> = ck.global_tys.clone().iter().map(|t| ck.deep(t)).collect();
    let (free, own) = (std::mem::take(&mut ck.unsafe_lines), std::mem::take(&mut ck.own_classes));
    let parents: HashMap<String, String> = ck.adts.keys().filter_map(|n| Some((n.clone(), ck.parent_name(n)?))).collect();
    let funcs: Vec<TFunc> = std::mem::take(&mut ck.funcs).into_iter().map(|f| f.expect("every function body is checked")).collect();
    let dbg = diag::debug_info(&funcs);
    let names = ck.globals.clone();
    let repl = rs.is_some();
    if let Some(rs) = rs {
        rs.slots = ck.slots.clone();
        rs.class_ids = ck.class_ids.clone();
    }
    let vl = crate::vlayout::Layout::new(&ck.adt_cache, &ck.values);
    let links = std::mem::take(&mut ck.links);
    let mut prog = crate::hir::Program { funcs, main: main_idx, adts: ck.adt_cache.clone(), vtables, n_slots, slot_single, globals, externs: ck.extern_sigs.clone(), links, uses_asm: ck.uses_asm, dbg, vl };
    if diag::wants_warnings() && !repl {
        let decls = ck.uncalled();
        if !decls.is_empty() {
            ck.funcs = (0..prog.funcs.len()).map(|_| None).collect();
            ck.try_uncalled(decls);
        }
    }
    drop(ck);
    crate::dump::checked(&prog);
    crate::generators::lower(&mut prog)?;
    if let Some(to) = crate::driver::coverage_file() {
        crate::coverage::instrument(&mut prog, &to);
    }
    if !repl {
        crate::prune::prune(&mut prog);
        let (clashes, idle) = crate::races::check(&prog, names.iter().map(|(n, g)| (*g as u32, n.clone())).collect(), &parents, &free, &own, diag::wants_warnings());
        idle.into_iter().for_each(diag::warn);
        if !clashes.is_empty() {
            clashes.into_iter().for_each(diag::report);
            return Err(FireflyError::new(0, 0, ""));
        }
        crate::gpromote::constants(&mut prog);
    }
    crate::faults::outline(&mut prog);
    crate::specialize::specialize(&mut prog);
    crate::specialize::join_texts(&mut prog);
    crate::gpromote::promote(&mut prog);
    crate::bce::optimize(&mut prog);
    Ok((prog, names))
}

pub type Program_ = crate::ast::Program;

/// Does a type expression mention any of `names` (type parameters)?
fn te_mentions(te: &crate::ast::TypeExpr, names: &[String]) -> bool {
    use crate::ast::TyKind;
    match &te.kind {
        TyKind::Named(n, args) => names.contains(n) || args.iter().any(|a| te_mentions(a, names)),
        TyKind::Array(x) => te_mentions(x, names),
        TyKind::Fn(ps, r) => ps.iter().any(|p| te_mentions(p, names)) || te_mentions(r, names),
        TyKind::Tuple(ts) => ts.iter().any(|t| te_mentions(t, names)),
        TyKind::Unit(_) | TyKind::Infer => false,
    }
}

/// Check a program and return every error found (empty when it is valid). Used by editor tooling.
pub fn check_program_diagnostics(prog: Program_) -> Vec<crate::error::FireflyError> {
    match check_program_all(prog) {
        Ok(_) => vec![],
        Err(es) => es,
    }
}
