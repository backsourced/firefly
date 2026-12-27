//! Generic functions that nothing calls. A generic is checked for the types it is used with, so one that is
//! never used would hide its mistakes until somebody calls it. `firefly check` and the editor try those with a
//! few types that fit, and warn about what is wrong with *all* of them, in the same words: an unknown name, a
//! wrong number of arguments. What depends on the type (`t.area()`, `a + b`) is said differently for each, or
//! goes well for one of them, and is left alone.

use super::*;

/// So many sets of types are tried for each function.
const TRIES: usize = 6;

impl Checker {
    /// The functions to try: with a body, generic (or in a generic class), and never used.
    pub fn uncalled(&self) -> Vec<usize> {
        let used: HashSet<usize> = self.inst.keys().map(|k| k.0).collect();
        (0..self.fns.len()).filter(|d| !used.contains(d) && !self.fns[*d].is_prelude && !self.fns[*d].generics.is_empty() && self.fns[*d].item.body.is_some()).collect()
    }

    /// Tries them. Nothing of the checker's state is of use for the program afterwards.
    pub fn try_uncalled(&mut self, decls: Vec<usize>) {
        let mut classes: Vec<Ty> = self.adts.iter().filter(|(_, d)| d.generics.is_empty() && matches!(&d.kind, AdtKind::Class(c) if c.line >> 20 != 1)).map(|(n, _)| Ty::Adt(n.clone(), vec![])).collect();
        classes.sort_by_key(|t| t.display());
        classes.truncate(TRIES - 1);
        // should a trial trip an internal assertion, nobody has to hear of it: the program itself is right
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let mut found: Vec<FireflyError> = Vec::new();
        for d in decls {
            let Ok(Some(es)) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.try_one(d, &classes))) else { continue };
            let name = diag::display_name(self, d);
            found.extend(es.into_iter().map(|mut e| {
                e.msg = format!("{} (in '{name}', which nothing calls yet)", e.msg);
                e
            }));
        }
        let _ = diag::take_errors();
        std::panic::set_hook(hook);
        found.into_iter().for_each(diag::warn);
    }

    /// What is wrong with function `d` whatever the types are. None: no types fit.
    fn try_one(&mut self, d: usize, classes: &[Ty]) -> Option<Vec<FireflyError>> {
        let generics = self.fns[d].generics.clone();
        let fits: Vec<Vec<Ty>> = generics.iter().map(|g| self.fitting(g, &generics, classes)).collect();
        // of one type alone it is not known what depends on it
        let alone: Vec<String> = fits.iter().filter(|f| f.len() == 1).map(|f| self.show(&f[0])).collect();
        let mut common: Option<Vec<FireflyError>> = None;
        for k in 0..TRIES {
            let targs: Vec<Ty> = fits.iter().enumerate().map(|(i, f)| f.get((k + i) % f.len().max(1)).cloned()).collect::<Option<_>>()?;
            let _ = diag::take_errors();
            self.st = State::new(HashMap::new());
            if self.check_decl_bounds(d, &targs, self.fns[d].item.line).is_err() {
                continue;
            }
            let idx = self.funcs.len();
            self.funcs.push(None);
            let last = self.check_instance(d, targs, idx).err();
            self.queue.clear();
            let mut es = diag::take_errors();
            es.extend(last);
            es.retain(|e| !e.msg.is_empty());
            common = Some(match common {
                None => es,
                Some(c) => c.into_iter().filter(|a| es.iter().any(|b| (a.line, a.col, &a.msg) == (b.line, b.col, &b.msg))).collect(),
            });
            if common.as_ref().is_some_and(|c| c.is_empty()) {
                break;
            }
        }
        common.map(|c| c.into_iter().filter(|e| !alone.iter().any(|t| e.msg.contains(t.as_str()))).collect())
    }

    /// Types that a type parameter accepts by its bounds.
    fn fitting(&mut self, g: &GenericParam, all: &[GenericParam], classes: &[Ty]) -> Vec<Ty> {
        let simple = [Ty::Int, Ty::Str, Ty::List(Box::new(Ty::Int)), Ty::Float, Ty::Bool];
        let mut out: Vec<Ty> = Vec::new();
        for b in &g.bound_types {
            // `T extends Shape`: the interface or class itself
            let env: HashMap<String, Ty> = all.iter().map(|g| (g.name.clone(), Ty::Int)).collect();
            if let Ok(t) = self.with_env(env, |s| s.resolve_ty(b)) {
                out.push(t);
            }
        }
        // (a class second: it has fields and methods, unlike the others)
        out.extend(simple[..1].iter().chain(classes.iter().take(1)).chain(&simple[1..]).chain(classes.iter().skip(1)).cloned());
        let gs = [g.clone()];
        out.retain(|t| self.check_bounds(&gs, std::slice::from_ref(t), "", 0, 0).is_ok());
        out.truncate(TRIES);
        out
    }
}
