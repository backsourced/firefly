//! Leaves out the parts of the standard library that a program does not use.
//!
//! The library's globals (tables, themes, timers, ...) are set up at the start of every
//! program. A global that no used code reads does not need to be: its setup is dropped, and so
//! are the library functions that only the setup called. Programs start faster, and builds are
//! smaller and quicker. Setting up a global of the library never has effects of its own
//! (nothing is printed or opened); the user's own globals are never touched.
//!
//! Runs on the checked program, before the other passes over it.

use crate::gpromote::{stmts, stmts_mut};
use crate::hir::*;
use std::collections::HashSet;

/// Is this line in the standard library? (See `error::file_of`.)
fn library(line: u32) -> bool {
    line >> 20 == 1
}

#[derive(Default)]
struct Uses {
    funcs: Vec<usize>,
    globals: Vec<usize>,
    types: Vec<Ty>,
}

fn uses(body: &mut [TStmt], out: &mut Uses) {
    stmts(body, &mut |s| {
        if let TStmt::SetGlobal(g, _) = s {
            out.globals.push(*g);
        }
    });
    stmts_mut(body, &mut |e| match &e.kind {
        TK::Global(g) => out.globals.push(*g),
        TK::Call(FnRef::Done(f), _) | TK::FuncValue(FnRef::Done(f)) | TK::MakeClosure { func: f, .. } | TK::Intr(Intr::FnAddr(f), _) => out.funcs.push(*f),
        TK::ClassAlloc => out.types.push(e.ty.clone()),
        _ => {}
    });
}

pub fn prune(prog: &mut Program) {
    if std::env::var_os("FIREFLY_NO_PRUNE").is_some() {
        return;
    }
    let (nf, ng) = (prog.funcs.len(), prog.globals.len());
    // the setup of each library global: where it is in the main function
    let mut setup: Vec<Vec<usize>> = vec![Vec::new(); ng];
    let mut main = std::mem::take(&mut prog.funcs[prog.main].body);
    let mut keep = vec![true; main.len()];
    for (i, s) in main.iter().enumerate() {
        if let TStmt::SetGlobal(g, e) = s {
            if library(e.line) && *g < ng {
                setup[*g].push(i);
                keep[i] = false;
            }
        }
    }
    let mut todo = Uses::default();
    let mut live_f = vec![false; nf];
    let mut live_g = vec![false; ng];
    let mut live_t: HashSet<Ty> = HashSet::new();
    let mut lists: Vec<&mut TStmt> = main.iter_mut().collect();
    for (i, s) in lists.iter_mut().enumerate() {
        if keep[i] {
            uses(std::slice::from_mut(*s), &mut todo);
        }
    }
    live_f[prog.main] = true;
    // the user's functions stay, used or not (exports, callbacks)
    for f in 0..nf {
        if f != prog.main && !prog.dbg.fn_lines.get(f).is_some_and(|&l| library(l)) {
            todo.funcs.push(f);
        }
    }
    loop {
        if let Some(f) = todo.funcs.pop() {
            if f < nf && !std::mem::replace(&mut live_f[f], true) {
                uses(&mut prog.funcs[f].body, &mut todo);
            }
        } else if let Some(g) = todo.globals.pop() {
            if g < ng && !std::mem::replace(&mut live_g[g], true) {
                for &i in &setup[g] {
                    keep[i] = true;
                    uses(std::slice::from_mut(lists[i]), &mut todo);
                }
            }
        } else if let Some(t) = todo.types.pop() {
            if live_t.insert(t.clone()) {
                // any of its methods may be called through its method table
                for v in prog.vtables.iter().filter(|v| v.ty == t) {
                    todo.funcs.extend(v.slots.iter().flatten());
                }
            }
        } else {
            break;
        }
    }
    drop(lists);
    let mut k = keep.iter();
    main.retain(|_| *k.next().unwrap());
    prog.funcs[prog.main].body = main;
    for (f, live) in live_f.iter().enumerate() {
        if !live {
            // calls go by number, so the function stays, without its code
            let line = prog.dbg.fn_lines.get(f).copied().unwrap_or(0);
            let msg = TExpr { kind: TK::Str("unused function called (this is a mistake in Firefly, please report it)".into()), ty: Ty::Str, line };
            let p = &mut prog.funcs[f];
            p.body = vec![TStmt::Expr(TExpr { kind: TK::Intr(Intr::Panic, vec![msg]), ty: Ty::Never, line })];
            p.var_tys.truncate(p.params.iter().max().map_or(0, |m| m + 1));
        }
    }
    for (g, live) in live_g.iter().enumerate() {
        if !live && setup[g].len() == 1 {
            // no storage to look after for the garbage collector
            prog.globals[g] = Ty::Int;
        }
    }
}
