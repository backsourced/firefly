//! Memory layout of value types (`value struct`), shared by every back end.
//!
//! A value of a value type is a flat sequence of *leaves*: its fields in declaration order,
//! with nested value-typed fields expanded in place. Every leaf is one 8-byte word in memory
//! (the same slot representation as any other field) and one register / SSA value / C local in
//! code. So `value struct Vec3 { float x, float y, float z }` is three doubles:
//!
//! * locals, parameters and results: one Cranelift variable / C local per leaf (scalar
//!   replacement); several results are returned as a multi-value return (Cranelift) or a small
//!   C struct;
//! * fields of classes and (reference) structs: the leaves are stored inline, so the object's
//!   slots are numbered by [`Layout::slot`] rather than by field index;
//! * arrays: elements of `8 * leaves` bytes, back to back (an array of `Vec3` is a flat block
//!   of doubles, not scanned by the collector unless a leaf is a pointer);
//! * lists: the same in the block that holds the elements ([`Layout::flat_list`]); the runtime
//!   finds the size of an element in the list's `flags`, and takes and hands out boxes;
//! * everywhere else a value is kept in one word (Map elements, tuple and enum payloads,
//!   closure captures, runtime calls): a fresh, never-mutated heap copy (a "box"), unboxed on
//!   every read. Boxes are only ever read, so sharing one between two lists is harmless.

use crate::hir::{AdtInfo, Ty};
use std::collections::{HashMap, HashSet};

/// Largest number of leaves of a value type (an array element must stay below 256 bytes).
pub const MAX_LEAVES: usize = 31;

#[derive(Clone, Debug, Default)]
pub struct Layout {
    /// value type -> leaf types (units erased to float)
    leaves: HashMap<Ty, Vec<Ty>>,
    /// value type -> first leaf of each field
    vfield: HashMap<Ty, Vec<usize>>,
    /// heap struct / class with inline value fields -> (first slot of each field, total slots)
    slots: HashMap<Ty, (Vec<usize>, usize)>,
}

fn leaf_norm(t: &Ty) -> Ty {
    match t {
        Ty::Unit(_) => Ty::Float,
        t => t.clone(),
    }
}

impl Layout {
    pub fn new(adts: &HashMap<Ty, AdtInfo>, values: &HashSet<String>) -> Layout {
        let mut l = Layout::default();
        let is_val = |t: &Ty| matches!(t, Ty::Adt(n, _) if values.contains(n));
        fn flat(t: &Ty, adts: &HashMap<Ty, AdtInfo>, is_val: &dyn Fn(&Ty) -> bool, depth: u32, out: &mut Vec<Ty>) {
            if depth < 64 && is_val(t) {
                if let Some(AdtInfo::Struct { fields, .. }) = adts.get(t) {
                    for (_, ft) in fields {
                        flat(ft, adts, is_val, depth + 1, out);
                    }
                    return;
                }
            }
            out.push(leaf_norm(t));
        }
        for (t, info) in adts {
            let AdtInfo::Struct { fields, .. } = info else { continue };
            if is_val(t) {
                let mut leaves = Vec::new();
                let mut starts = Vec::new();
                for (_, ft) in fields {
                    starts.push(leaves.len());
                    flat(ft, adts, &is_val, 0, &mut leaves);
                }
                l.leaves.insert(t.clone(), leaves);
                l.vfield.insert(t.clone(), starts);
            } else if fields.iter().any(|(_, ft)| is_val(ft)) {
                let mut starts = Vec::new();
                let mut n = 0;
                for (_, ft) in fields {
                    starts.push(n);
                    let mut v = Vec::new();
                    flat(ft, adts, &is_val, 0, &mut v);
                    n += v.len();
                }
                l.slots.insert(t.clone(), (starts, n));
            }
        }
        l
    }

    /// Every value type of the program.
    pub fn value_types(&self) -> impl Iterator<Item = &Ty> {
        self.leaves.keys()
    }

    /// Is `t` a value type (laid out as leaves)?
    pub fn is_value(&self, t: &Ty) -> bool {
        self.leaves.contains_key(t)
    }

    /// Leaf types of a value type; `[t]` for any other type with a value; `[]` for void.
    pub fn flat(&self, t: &Ty) -> Vec<Ty> {
        match self.leaves.get(t) {
            Some(l) => l.clone(),
            None if matches!(t, Ty::Void | Ty::Never) => vec![],
            None => vec![t.clone()],
        }
    }

    /// Number of leaves (1 for a non-value type).
    pub fn n(&self, t: &Ty) -> usize {
        self.leaves.get(t).map_or(1, |l| l.len())
    }

    /// (first leaf, number of leaves) of field `idx` of value type `t`.
    pub fn field(&self, t: &Ty, idx: usize) -> (usize, usize) {
        let starts = &self.vfield[t];
        let end = starts.get(idx + 1).copied().unwrap_or(self.leaves[t].len());
        (starts[idx], end - starts[idx])
    }

    /// First 8-byte slot of field `idx` in a heap object (struct, class, tuple, enum payload)
    /// of type `t`.
    pub fn slot(&self, t: &Ty, idx: usize) -> usize {
        match self.slots.get(t) {
            Some((s, _)) => s[idx],
            None => idx,
        }
    }

    /// Does heap struct / class `t` hold value-typed fields inline?
    pub fn has_inline(&self, t: &Ty) -> bool {
        self.slots.contains_key(t)
    }

    /// Number of 8-byte slots of a heap struct / class with `nfields` fields.
    pub fn nslots(&self, t: &Ty, nfields: usize) -> usize {
        match self.slots.get(t) {
            Some((_, n)) => *n,
            None => nfields,
        }
    }

    /// Does a value of type `t` hold a heap pointer somewhere?
    pub fn has_ptr(&self, t: &Ty) -> bool {
        self.flat(t).iter().any(is_ptr_leaf)
    }

    /// Bytes per array element (see `hir::elem_size`).
    pub fn elem_size(&self, el: &Ty) -> i64 {
        match self.leaves.get(el) {
            Some(l) => 8 * l.len() as i64,
            None => crate::hir::elem_size(el),
        }
    }

    /// The `flags` of `firefly_arr_new` / `firefly_arr_copy` (see `hir::arr_flags`).
    pub fn arr_flags(&self, el: &Ty) -> i64 {
        match self.leaves.get(el) {
            Some(l) => l.iter().any(is_ptr_leaf) as i64 | ((8 * l.len() as i64) << 8),
            None => crate::hir::arr_flags(el),
        }
    }

    /// Does a list keep its elements of type `el` as leaves, back to back?
    pub fn flat_list(&self, el: &Ty) -> bool {
        self.leaves.get(el).is_some_and(|l| !l.is_empty())
    }

    /// The `flags` of `firefly_list_new` for elements of type `el`.
    pub fn list_flags(&self, el: &Ty) -> i64 {
        match self.flat_list(el) {
            true => self.arr_flags(el),
            false => is_ptr_leaf(el) as i64,
        }
    }

    /// The runtime function for `name` with a result of type `ret`: elements that a list holds as
    /// leaves are taken out of it as a copy.
    pub fn list_fn(&self, name: &'static str, ret: &Ty) -> &'static str {
        match name {
            "firefly_list_pop" if self.flat_list(ret) => "firefly_list_pop_value",
            "firefly_list_remove" if self.flat_list(ret) => "firefly_list_remove_value",
            _ => name,
        }
    }

    /// The runtime lists the keys and values of a map as it holds them, as boxes: the flags for
    /// `firefly_list_of_values`, if the program wants a list of leaves.
    pub fn boxes_to_values(&self, name: &str, ret: &Ty) -> Option<i64> {
        match ret {
            Ty::List(el) if matches!(name, "firefly_map_keys" | "firefly_map_values") && self.flat_list(el) => Some(self.list_flags(el)),
            _ => None,
        }
    }

    /// The `kind` argument of `firefly_map_new` for keys of type `k`: 0 = 64-bit values,
    /// 1 = strings by content, 2 | (bytes << 8) = boxed value-type keys compared bytewise.
    pub fn map_kind(&self, k: &Ty) -> i64 {
        match self.leaves.get(k) {
            Some(l) => 2 | ((8 * l.len() as i64) << 8),
            None => (*k == Ty::Str) as i64,
        }
    }
}

pub fn is_ptr_leaf(t: &Ty) -> bool {
    !matches!(t, Ty::Int | Ty::Float | Ty::Char | Ty::Sized(_) | Ty::F32 | Ty::Bool | Ty::Void | Ty::Never | Ty::Unit(_))
}
