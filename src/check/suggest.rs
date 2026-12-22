//! "Did you mean ...?" for undefined names, unknown types, fields and methods (see explain.rs).

use super::*;

impl Checker {
    /// Names a bare identifier could refer to here.
    fn visible_names(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for c in &self.st.ctxs {
            for s in &c.scopes {
                v.extend(s.keys().cloned());
            }
            v.extend(c.cap_names.keys().cloned());
        }
        v.extend(self.globals.keys().cloned());
        v.extend(self.fn_overloads.keys().cloned());
        v.extend(self.free_fns.keys().cloned());
        v.extend(self.adts.keys().cloned());
        v.extend(builtins::TABLE.iter().filter(|e| !e.4).map(|e| e.0.to_string()));
        v.extend(builtins::HAND_CODED.iter().map(|s| s.to_string()));
        v
    }

    /// ` (did you mean `x`?)` or "".
    fn mean(s: Option<String>) -> String {
        s.map(|x| format!(" (did you mean `{x}`?)")).unwrap_or_default()
    }

    /// Like `hint_name`, for a name that is called.
    pub(super) fn hint_called(&self, name: &str) -> String {
        if matches!(name, "i8" | "i16" | "i32" | "u8" | "u16" | "u32" | "u64" | "f32") {
            return format!("; to convert a number write `x as {name}`");
        }
        self.hint_name(name)
    }

    pub(super) fn hint_name(&self, name: &str) -> String {
        let names = self.visible_names();
        Self::mean(crate::explain::suggest(name, names.iter().map(|s| s.as_str())))
    }

    pub(super) fn hint_type(&self, name: &str) -> String {
        let mut names: Vec<String> = self.adts.keys().cloned().collect();
        names.extend(BUILTIN_TYPE_NAMES.iter().map(|s| s.to_string()));
        Self::mean(crate::explain::suggest(name, names.iter().map(|s| s.as_str())))
    }

    pub(super) fn hint_field(&self, ty: &Ty, name: &str) -> String {
        let mut names: Vec<String> = Vec::new();
        let mut cur = match ty {
            Ty::Adt(n, _) => Some(n.clone()),
            _ => None,
        };
        let mut guard = 0;
        while let Some(n) = cur.take() {
            guard += 1;
            if guard > 32 {
                break;
            }
            let Some(d) = self.adts.get(&n).cloned() else { break };
            match &d.kind {
                AdtKind::Struct(fs) => names.extend(fs.iter().map(|f| f.0.clone())),
                AdtKind::Class(c) => {
                    names.extend(c.fields.iter().map(|f| f.name.clone()));
                    if let Some(TypeExpr { kind: TyKind::Named(p, _), .. }) = &c.parent {
                        cur = Some(p.clone());
                    }
                }
                _ => {}
            }
        }
        Self::mean(crate::explain::suggest(name, names.iter().map(|s| s.as_str())))
    }

    pub(super) fn hint_method(&mut self, ty: &Ty, name: &str) -> String {
        if matches!(ty, Ty::Array(_)) && matches!(name, "push" | "append" | "add" | "pop" | "insert" | "remove" | "clear" | "extend") {
            return " (an array has a fixed size; use a List, or make one with `.to_list()`)".into();
        }
        let mut names = self.method_names(ty);
        if matches!(ty, Ty::Str | Ty::List(_) | Ty::Map(..) | Ty::Array(_)) {
            // methods of the built-in types are compiler built-ins
            names.extend(builtins::TABLE.iter().filter(|e| e.4).map(|e| e.0.to_string()));
            names.extend(["len", "get", "set", "has", "keys", "values", "remove", "contains", "slice", "map", "filter", "sort", "join", "split"].iter().map(|s| s.to_string()));
        }
        Self::mean(crate::explain::suggest(name, names.iter().map(|s| s.as_str())))
    }
}
