//! `firefly build` without a C compiler: the program's machine code becomes one block of bytes
//! ("image") behind a ready-made executable that holds the runtime (`rt/src/bin/firefly-base.rs`,
//! embedded by build.rs). That executable maps the image into memory at start-up, fills in the
//! addresses of the runtime's functions and jumps to it (`rt/src/program.rs`). No linker takes part.
//!
//! In the image: code, then what the code reaches the outside through (jumps and addresses), then
//! data. Everything inside refers to everything else by distance, so only addresses remain to be
//! filled in at start-up.

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{LibCall, Signature};
use cranelift_codegen::isa::{OwnedTargetIsa, TargetIsa};
use cranelift_module::{DataDescription, DataId, FuncId, Init, Linkage, Module, ModuleDeclarations, ModuleError, ModuleReloc, ModuleRelocTarget, ModuleResult};
use firefly_rt::program::{Fixup, Image, PAGE};
use std::collections::{BTreeMap, HashMap};

pub struct ImageModule {
    isa: OwnedTargetIsa,
    libcalls: Box<dyn Fn(LibCall) -> String + Send + Sync>,
    decls: ModuleDeclarations,
    code: Vec<u8>,
    data: Vec<u8>,
    funcs: HashMap<FuncId, usize>,
    datas: HashMap<DataId, usize>,
    /// (in the data?, where the function or object starts, what to fill in there)
    relocs: Vec<(bool, usize, ModuleReloc)>,
}

fn align(v: &mut Vec<u8>, to: usize) {
    v.resize(v.len().next_multiple_of(to.max(1)), 0);
}

impl ImageModule {
    pub fn new(isa: OwnedTargetIsa, libcalls: Box<dyn Fn(LibCall) -> String + Send + Sync>) -> Self {
        ImageModule { isa, libcalls, decls: Default::default(), code: Vec::new(), data: Vec::new(), funcs: HashMap::new(), datas: HashMap::new(), relocs: Vec::new() }
    }

    fn name_of(&self, t: &ModuleRelocTarget) -> Result<String, String> {
        Ok(match t {
            ModuleRelocTarget::User { namespace: 0, index } => {
                let id = FuncId::from_u32(*index);
                self.decls.get_function_decl(id).linkage_name(id).into_owned()
            }
            ModuleRelocTarget::User { index, .. } => {
                let id = DataId::from_u32(*index);
                self.decls.get_data_decl(id).linkage_name(id).into_owned()
            }
            ModuleRelocTarget::LibCall(c) => (self.libcalls)(*c),
            other => return Err(format!("the code generator wants the unknown symbol {other}")),
        })
    }

    /// Everything in its place. `main` is the function the program starts with.
    pub fn finish(mut self, main: FuncId, links: Vec<String>) -> Result<Vec<u8>, String> {
        let relocs = std::mem::take(&mut self.relocs);
        let arm = cfg!(target_arch = "aarch64");
        // behind the code: a jump and an address for each outside symbol that is called or loaded
        let mut names: Vec<String> = Vec::new();
        let mut index: HashMap<String, u32> = HashMap::new();
        let mut fixups: Vec<Fixup> = Vec::new();
        let mut jumps: HashMap<String, usize> = HashMap::new();
        // (by the printed form: the targets themselves can't be keys)
        let mut slots: BTreeMap<String, (ModuleRelocTarget, usize)> = BTreeMap::new();
        let mut code = std::mem::take(&mut self.code);
        align(&mut code, 16);
        let inside = |s: &Self, t: &ModuleRelocTarget| match t {
            ModuleRelocTarget::User { namespace: 0, index } => s.funcs.get(&FuncId::from_u32(*index)).map(|o| (false, *o)),
            ModuleRelocTarget::User { index, .. } => s.datas.get(&DataId::from_u32(*index)).map(|o| (true, *o)),
            ModuleRelocTarget::FunctionOffset(f, o) => s.funcs.get(f).map(|x| (false, *x + *o as usize)),
            _ => None,
        };
        let mut number = |name: String| *index.entry(name).or_insert_with_key(|n| {
            names.push(n.clone());
            names.len() as u32
        });
        for (_, _, r) in &relocs {
            match r.kind {
                Reloc::X86CallPCRel4 | Reloc::X86CallPLTRel4 | Reloc::X86PCRel4 | Reloc::Arm64Call if inside(&self, &r.name).is_none() => {
                    let name = self.name_of(&r.name)?;
                    if matches!(r.kind, Reloc::X86PCRel4) {
                        return Err(format!("the code generator wants '{name}' to be near"));
                    }
                    if !jumps.contains_key(&name) {
                        jumps.insert(name.clone(), code.len());
                        if arm {
                            code.extend(0x5800_0050u32.to_le_bytes()); // ldr x16, the address behind
                            code.extend(0xd61f_0200u32.to_le_bytes()); // br x16
                        } else {
                            code.extend([0xff, 0x25, 2, 0, 0, 0, 0xcc, 0xcc]); // jmp [rip + 2]
                        }
                        fixups.push(Fixup { at: code.len() as u64, symbol: number(name), add: 0 });
                        code.extend([0; 8]);
                    }
                }
                Reloc::X86GOTPCRel4 | Reloc::Aarch64AdrGotPage21 | Reloc::Aarch64Ld64GotLo12Nc if !slots.contains_key(&r.name.to_string()) => {
                    slots.insert(r.name.to_string(), (r.name.clone(), code.len()));
                    if inside(&self, &r.name).is_none() {
                        fixups.push(Fixup { at: code.len() as u64, symbol: number(self.name_of(&r.name)?), add: 0 });
                    }
                    code.extend([0; 8]);
                }
                _ => {}
            }
        }
        align(&mut code, PAGE);
        let split = code.len();
        let place = |s: &Self, t: &ModuleRelocTarget| inside(s, t).map(|(d, o)| if d { split + o } else { o });
        for (t, at) in slots.values() {
            if let Some(p) = place(&self, t) {
                fixups.push(Fixup { at: *at as u64, symbol: 0, add: p as i64 });
            }
        }
        let mut image = code;
        image.append(&mut self.data);
        for (in_data, start, r) in &relocs {
            let at = if *in_data { split } else { 0 } + start + r.offset as usize;
            let here = |image: &[u8]| u32::from_le_bytes(image[at..at + 4].try_into().unwrap());
            let to = match r.kind {
                Reloc::X86GOTPCRel4 | Reloc::Aarch64AdrGotPage21 | Reloc::Aarch64Ld64GotLo12Nc => Some(slots[&r.name.to_string()].1),
                _ => place(&self, &r.name),
            };
            let to = match (to, r.kind) {
                (_, Reloc::Abs8) => {
                    let (symbol, base) = match to {
                        Some(p) => (0, p as i64),
                        None => (number(self.name_of(&r.name)?), 0),
                    };
                    fixups.push(Fixup { at: at as u64, symbol, add: base + r.addend });
                    continue;
                }
                (Some(p), _) => p as i64,
                (None, _) => jumps[&self.name_of(&r.name)?] as i64,
            };
            let what = to + r.addend;
            let far = || format!("the program is too large to build without a C compiler ({:?})", r.kind);
            let new = match r.kind {
                Reloc::X86PCRel4 | Reloc::X86CallPCRel4 | Reloc::X86CallPLTRel4 | Reloc::X86GOTPCRel4 => i32::try_from(what - at as i64).map_err(|_| far())? as u32,
                Reloc::Arm64Call => {
                    let d = (what - at as i64) >> 2;
                    if !(-(1 << 25)..1 << 25).contains(&d) {
                        return Err(far());
                    }
                    here(&image) | (d as u32 & 0x03ff_ffff)
                }
                // (the image begins at a page, so pages inside it are known now)
                Reloc::Aarch64AdrPrelPgHi21 | Reloc::Aarch64AdrGotPage21 => {
                    let d = (what >> 12) - (at as i64 >> 12);
                    if !(-(1 << 20)..1 << 20).contains(&d) {
                        return Err(far());
                    }
                    here(&image) | (d as u32 & 3) << 29 | (d as u32 >> 2 & 0x7ffff) << 5
                }
                Reloc::Aarch64AddAbsLo12Nc => here(&image) | (what as u32 & 0xfff) << 10,
                Reloc::Aarch64Ld64GotLo12Nc => here(&image) | (what as u32 & 0xff8) << 7,
                other => return Err(format!("the code generator wants {other:?}, which is not supported without a C compiler")),
            };
            image[at..at + 4].copy_from_slice(&new.to_le_bytes());
        }
        let main = self.funcs[&main] as u64;
        Ok(Image { bytes: image, split: split as u64, main, names, fixups, links }.pack())
    }
}

impl Module for ImageModule {
    fn isa(&self) -> &dyn TargetIsa {
        &*self.isa
    }

    fn declarations(&self) -> &ModuleDeclarations {
        &self.decls
    }

    fn declare_function(&mut self, name: &str, linkage: Linkage, signature: &Signature) -> ModuleResult<FuncId> {
        Ok(self.decls.declare_function(name, linkage, signature)?.0)
    }

    fn declare_anonymous_function(&mut self, signature: &Signature) -> ModuleResult<FuncId> {
        self.decls.declare_anonymous_function(signature)
    }

    fn declare_data(&mut self, name: &str, linkage: Linkage, writable: bool, tls: bool) -> ModuleResult<DataId> {
        Ok(self.decls.declare_data(name, linkage, writable, tls)?.0)
    }

    fn declare_anonymous_data(&mut self, writable: bool, tls: bool) -> ModuleResult<DataId> {
        self.decls.declare_anonymous_data(writable, tls)
    }

    fn define_function_with_control_plane(&mut self, id: FuncId, ctx: &mut cranelift_codegen::Context, plane: &mut ControlPlane) -> ModuleResult<()> {
        ctx.compile(self.isa(), plane)?;
        let c = ctx.compiled_code().unwrap();
        let relocs: Vec<ModuleReloc> = c.buffer.relocs().iter().map(|r| ModuleReloc::from_mach_reloc(r, &ctx.func, id)).collect();
        self.define_function_bytes(id, c.buffer.min_alignment as u64, c.code_buffer(), &relocs)
    }

    fn define_function_bytes(&mut self, id: FuncId, alignment: u64, bytes: &[u8], relocs: &[ModuleReloc]) -> ModuleResult<()> {
        let to = alignment.max(self.isa.function_alignment().minimum as u64).max(self.isa.symbol_alignment());
        align(&mut self.code, to as usize);
        let at = self.code.len();
        if self.funcs.insert(id, at).is_some() {
            return Err(ModuleError::DuplicateDefinition(self.decls.get_function_decl(id).linkage_name(id).into_owned()));
        }
        self.code.extend_from_slice(bytes);
        self.relocs.extend(relocs.iter().map(|r| (false, at, r.clone())));
        Ok(())
    }

    fn define_data(&mut self, id: DataId, d: &DataDescription) -> ModuleResult<()> {
        align(&mut self.data, d.align.unwrap_or(1).max(self.isa.symbol_alignment()).max(8) as usize);
        let at = self.data.len();
        if self.datas.insert(id, at).is_some() {
            return Err(ModuleError::DuplicateDefinition(self.decls.get_data_decl(id).linkage_name(id).into_owned()));
        }
        match &d.init {
            Init::Bytes { contents } => self.data.extend_from_slice(contents),
            Init::Zeros { size } => self.data.resize(at + size, 0),
            Init::Uninitialized => {}
        }
        self.relocs.extend(d.all_relocs(Reloc::Abs8).map(|r| (true, at, r)));
        Ok(())
    }
}
