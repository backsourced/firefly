//! Value types (`value struct`): checks specific to value semantics.
//!
//! A value struct is an ordinary struct to the type checker (construction, fields, methods,
//! operators, equality, printing, JSON, reflection, generics all work unchanged); the back ends
//! give it value semantics (see `vlayout.rs`). What the checker adds:
//!   * a value cannot contain itself and has at most `MAX_LEAVES` scalar leaves;
//!   * a field can only be assigned through a *place*: a local, a global, a field of an object
//!     or an array element (recursively through value fields), never through a temporary copy
//!     such as `list[i].x = 1` or `make().x = 1`;
//!   * methods receive `self` by value, so assigning `self.x` would change a copy nobody sees:
//!     it is rejected (return a new value instead); fields of a value captured by a closure
//!     likewise.

use super::*;
use crate::vlayout::MAX_LEAVES;

impl Checker {
    pub fn is_value_ty(&self, t: &Ty) -> bool {
        matches!(self.shallow(t), Ty::Adt(n, _) if self.values.contains(&n))
    }

    /// Leaf types of a value type (fields flattened), checking that it does not contain itself.
    pub fn value_leaves(&mut self, t: &Ty) -> Result<Vec<Ty>> {
        let mut out = Vec::new();
        let mut stack = Vec::new();
        self.leaves_into(t, &mut stack, &mut out)?;
        Ok(out)
    }

    fn leaves_into(&mut self, t: &Ty, stack: &mut Vec<String>, out: &mut Vec<Ty>) -> Result<()> {
        let t = self.deep(t);
        let Ty::Adt(n, _) = &t else {
            out.push(t);
            return Ok(());
        };
        if !self.values.contains(n) {
            out.push(t);
            return Ok(());
        }
        if stack.contains(n) {
            return err(
                self.st.zline,
                1,
                format!("value struct '{}' contains itself; a value cannot hold itself (use `struct` or a class for recursive data)", stack[0]),
            );
        }
        stack.push(n.clone());
        if let AdtInfo::Struct { fields, .. } = self.adt_info(&t)? {
            for (_, ft) in fields {
                self.leaves_into(&ft, stack, out)?;
                if out.len() > MAX_LEAVES {
                    return err(self.st.zline, 1, format!("value struct '{}' is too large: at most {MAX_LEAVES} number/reference fields (nested values counted)", stack[0]));
                }
            }
        }
        stack.pop();
        Ok(())
    }

    /// Called when a value type's layout is registered (zonk `validate`).
    pub fn check_value_type(&mut self, t: &Ty) -> Result<()> {
        if self.is_value_ty(t) {
            self.value_leaves(t)?;
        }
        Ok(())
    }

    /// May `k` be a map key? Value types qualify when they hold no references (keys are
    /// hashed and compared bytewise).
    pub fn value_key_ok(&mut self, k: &Ty) -> Result<bool> {
        if !self.is_value_ty(k) {
            return Ok(false);
        }
        let leaves = self.value_leaves(k)?;
        if leaves.iter().any(crate::vlayout::is_ptr_leaf) {
            return err(self.st.zline, 1, format!("a value struct used as a map key may only contain numbers, chars and bools ('{}' holds a reference)", k.display()));
        }
        Ok(true)
    }

    /// `flags` for `firefly_arr_copy` of an array of value type `el` (None: not a value type).
    pub fn value_arr_flags(&mut self, el: &Ty) -> Result<Option<i64>> {
        if !self.is_value_ty(el) {
            return Ok(None);
        }
        let l = self.value_leaves(el)?;
        Ok(Some(l.iter().any(crate::vlayout::is_ptr_leaf) as i64 | ((8 * l.len() as i64) << 8)))
    }

    /// `obj.f = ...` where `obj` has a value type: `obj` must be a place.
    pub fn check_value_place(&mut self, obj: &TExpr, line: u32, col: u32) -> Result<()> {
        match &obj.kind {
            TK::Var(id) => {
                let id = *id;
                let c = self.ctx();
                if c.var_names.get(&id).is_some_and(|n| n == "self") && !c.is_lambda {
                    return err(
                        line,
                        col,
                        format!(
                            "cannot assign to a field of `self`: methods of value struct '{}' get a copy of the value; return a new value instead",
                            obj.ty.display()
                        ),
                    );
                }
                if c.captures.iter().any(|cap| cap.local_id == id) {
                    return err(line, col, "cannot assign to a field of a captured value: closures capture value structs by copy");
                }
                Ok(())
            }
            TK::Global(_) => Ok(()),
            TK::Field(base, _) => {
                if self.is_value_ty(&base.ty) {
                    self.check_value_place(base, line, col)
                } else {
                    Ok(())
                }
            }
            TK::Index(arr, _) if matches!(self.shallow(&arr.ty), Ty::Array(_)) => Ok(()),
            _ => err(
                line,
                col,
                format!(
                    "cannot assign to a field of a temporary {} value: value structs are copied, so this would change a copy; assign to a variable, field or array element (for a list: `var t = xs[i]; t.x = 1; xs[i] = t`)",
                    self.show(&obj.ty)
                ),
            ),
        }
    }
}

/// A place expression that can be evaluated twice without side effects (for `v.x += 1`).
pub fn is_pure_place(e: &TExpr) -> bool {
    match &e.kind {
        TK::Var(_) | TK::Global(_) | TK::Int(_) => true,
        TK::Field(b, _) => is_pure_place(b),
        TK::Index(a, i) => is_pure_place(a) && is_pure_place(i),
        TK::InBounds(x) => is_pure_place(x),
        TK::Bin(_, a, b) => is_pure_place(a) && is_pure_place(b),
        _ => false,
    }
}

/// A type defined by the program replaces a standard-library type of the same name (e.g. a
/// program's own `Vec2` instead of `std/math3d.ffx`'s), together with the library's `impl`
/// blocks for it. Library items are those of file id 1 (see `driver::PRELUDE`).
pub fn shadow_prelude_types(items: &mut Items) {
    let lib = |line: u32| (line >> 20) == 1;
    let mut user: HashSet<String> = HashSet::new();
    user.extend(items.structs.iter().filter(|x| !lib(x.line)).map(|x| x.name.clone()));
    user.extend(items.classes.iter().filter(|x| !lib(x.line)).map(|x| x.name.clone()));
    user.extend(items.enums.iter().filter(|x| !lib(x.line)).map(|x| x.name.clone()));
    user.extend(items.interfaces.iter().filter(|x| !lib(x.line)).map(|x| x.name.clone()));
    let shadowed: HashSet<String> = items
        .structs
        .iter()
        .filter(|x| lib(x.line) && user.contains(&x.name))
        .map(|x| x.name.clone())
        .collect();
    if shadowed.is_empty() {
        return;
    }
    items.structs.retain(|x| !(lib(x.line) && shadowed.contains(&x.name)));
    items.impls.retain(|im| !(lib(im.line) && matches!(&im.self_ty.kind, TyKind::Named(n, _) if shadowed.contains(n))));
}
