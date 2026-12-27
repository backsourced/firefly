//! Finds data that two threads could use at the same time while one of them changes it, and refuses the program.
//!
//! The whole checked program is walked once in the order it runs in, function by function. For every value
//! the walk knows which object it can be: one that this function made (`Base::Made`), one it was given
//! (`Base::In`), one in a global (`Base::Global`) or one from an unknown place (`Base::Heap`). It notes
//!
//! * each access to a field, an element or a global, with the locks that are held at that moment,
//! * each start of a thread or light task, with everything its function will touch, and
//! * each `join`, which ends that.
//!
//! Two accesses are a mistake when they can happen at the same time, can mean the same place, one of them
//! writes, and no lock is held during both. What a function does is worked out once for each kind of
//! closures it gets (`Shape`), in terms of what it is given, and put in place where it is called.
//!
//! Objects are told apart by where they were made, fields by class and name. Elements of a list or
//! array are one place, except that writing `xs[i]` with an `i` that belongs to the thread is taken to hit another element in
//! each thread. The thread-safe classes of the library (`TRUSTED`) look after their own fields.

use crate::error::FireflyError;
use crate::hir::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

/// Classes of the library that may be used by several threads at once.
const TRUSTED: &[&str] = &[
    "Mutex", "Condition", "Atomic", "Channel", "WaitGroup", "RwLock", "Thread", "LightTask", "Server", "WebSocket", "Db", "TcpServer", "TcpConnection", "UdpSocket", "Process",
    "CookieStore", "HttpStream", "Log",
];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
enum Base {
    /// input `n` of the function (a parameter, or something captured by a closure among them)
    In(u32),
    Global(u32),
    Made(u32),
    Heap,
}

/// A place: an object, then the last field on the way to it, then how many times into a container.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Place {
    base: Base,
    /// class and number of the field
    field: Option<(u32, u16)>,
    elems: u8,
    /// everything that can be reached from here
    deep: bool,
}

impl Place {
    fn of(base: Base) -> Place {
        Place { base, field: None, elems: 0, deep: false }
    }
    fn elem(self) -> Place {
        Place { elems: (self.elems + 1).min(3), ..self }
    }
    fn field(self, class: u32, i: usize) -> Place {
        Place { field: Some((class, i as u16)), elems: 0, ..self }
    }
    /// this place, seen from where `base` is `to`
    fn on(self, to: Place) -> Place {
        match self.field {
            Some(_) => Place { base: to.base, ..self },
            None => Place { base: to.base, field: to.field, elems: (self.elems + to.elems).min(3), deep: self.deep || to.deep },
        }
    }
}

/// What a value can be.
#[derive(Clone, Default, PartialEq, Debug)]
struct Val {
    objs: BTreeSet<Place>,
    closures: Vec<Closure>,
    /// the inputs that a number was worked out from
    from: u64,
    /// the inputs that chose it out of a list: `rows[i]`
    chosen: u64,
}

#[derive(Clone, PartialEq, Debug)]
struct Closure {
    func: usize,
    caps: Vec<Val>,
}

impl Val {
    /// Without closures that are more than `depth` closures deep: those are told apart by their type only.
    fn trim(&mut self, depth: usize) {
        if depth == 0 {
            if !self.closures.is_empty() {
                self.closures.clear();
                self.objs.insert(Place::of(Base::Heap));
            }
            return;
        }
        for c in &mut self.closures {
            c.caps.iter_mut().for_each(|v| v.trim(depth - 1));
        }
    }
    fn obj(p: Place) -> Val {
        Val { objs: BTreeSet::from([p]), ..Val::default() }
    }
    fn add(&mut self, o: &Val) {
        // (a value that can be very many things is not worth following)
        if self.objs.len() < 24 {
            self.objs.extend(o.objs.iter().copied());
        }
        for c in &o.closures {
            if self.closures.len() < 6 && !self.closures.contains(c) {
                self.closures.push(c.clone());
            }
        }
        self.from |= o.from;
        self.chosen |= o.chosen;
    }
    fn with(mut self, o: &Val) -> Val {
        self.add(o);
        self
    }
}

/// How an input looks: which closures it can be, if it is one.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
enum Shape {
    Obj,
    Closures(Vec<(usize, Vec<Shape>)>),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
struct Lock {
    at: Place,
    /// a `read_lock`: others can read as well
    shared: bool,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct Access {
    at: Place,
    write: bool,
    /// for an element: the inputs its index was worked out from
    own: u64,
    locks: Vec<Lock>,
    line: u32,
}

#[derive(Clone, Debug)]
struct Task {
    /// the handle that `join` is called on
    handle: Option<u32>,
    /// where it starts
    site: u32,
    does: Rc<Vec<Access>>,
    /// inputs of its function that are different in each of its threads
    own: u64,
    /// several run at once
    many: bool,
    /// the `WaitGroup`s on which it says that it is done
    signals: Vec<Place>,
}

/// A call of a function that is kept in a place, which only the caller knows more about.
#[derive(Clone, Debug)]
struct Later {
    at: Place,
    ty: Ty,
    args: Vec<Val>,
    locks: Vec<Lock>,
    line: u32,
}

/// What a function does, in terms of its inputs.
#[derive(Clone, Default, Debug)]
struct Summary {
    does: Vec<Access>,
    /// tasks that still run when it returns
    tasks: Vec<Task>,
    ret: Val,
    /// what it stored where others can see it
    stores: Vec<(Place, Val)>,
    /// locks that it took and did not give back, and the other way around
    takes: Vec<Lock>,
    gives: Vec<Lock>,
    /// functions for the server, and whether the server runs now
    handlers: Vec<Closure>,
    serves: bool,
    joins: Vec<Place>,
    signals: Vec<Place>,
    waits: Vec<Place>,
    later: Vec<Later>,
}

#[derive(Clone, Default)]
struct State {
    // (copied at every branch, changed at few)
    vars: Rc<HashMap<usize, Val>>,
    holds: Rc<HashMap<Place, Val>>,
    locks: Vec<Lock>,
    tasks: Vec<Task>,
    handlers: Vec<Closure>,
    serves: bool,
    /// nothing after a `return` runs
    over: bool,
}

/// A function of the library that the walk knows by name.
#[derive(Clone, Copy, PartialEq)]
enum Known {
    /// `spawn`, `go` and the like: a task with its handle
    Start,
    /// `parallel_for`
    ForEach,
    /// `parallel_map`
    MapEach,
    Join,
    JoinAll,
    Lock { shared: bool },
    Unlock { shared: bool },
    TryLock,
    /// hands its second argument to another thread
    Send,
    Receive,
    /// `WaitGroup.done` and `WaitGroup.wait`
    Done,
    WaitAll,
    /// takes functions that run later, for many visitors at once
    Register,
    /// takes functions that run later, but on the thread that is here now
    Listen,
    Serve,
    /// nothing in it matters here
    Nothing,
}

struct Walk<'a> {
    prog: &'a Program,
    known: Vec<Option<Known>>,
    /// can a call of this function start a task?
    starts: Vec<bool>,
    /// classes by name, in the order they are met
    classes: HashMap<String, u32>,
    /// the class that each class extends
    parents: &'a HashMap<String, String>,
    /// the number of fields of each class
    sizes: HashMap<String, usize>,
    trusted: Vec<bool>,
    names: Vec<String>,
    /// fields that something writes: the others need no look
    written: HashSet<(u32, u16)>,
    done: HashMap<(usize, Vec<Shape>), Rc<Summary>>,
    going: HashSet<(usize, Vec<Shape>)>,
    /// closures that were stored somewhere, by their type
    stored: HashMap<Ty, Vec<usize>>,
    made: u32,
    /// functions that were looked at
    visited: HashSet<usize>,
    /// looking at code that does not run: a function whose servers count as started at its end
    root: Option<usize>,
    /// functions within the summary being worked out
    depth: usize,
    /// calls of kept functions that are being followed
    kept: usize,
    found: Vec<FireflyError>,
    seen: HashSet<(Option<(u32, u16)>, u32)>,
    std_globals: Vec<bool>,
    /// global names for messages
    globals: HashMap<u32, String>,
    /// variables that objects were first put into
    called: HashMap<u32, String>,
    /// classes of objects
    kinds: HashMap<u32, u32>,
    /// classes that the program itself declares
    own: &'a HashSet<String>,
    /// lines in `unsafe { }`: there the programmer answers for it
    free: &'a HashSet<u32>,
}

/// One function while it is walked.
struct Fun {
    id: usize,
    does: Vec<Access>,
    seen: HashSet<Access>,
    ret: Val,
    stores: Vec<(Place, Val)>,
    gives: Vec<Lock>,
    joins: Vec<Place>,
    signals: Vec<Place>,
    waits: Vec<Place>,
    later: Vec<Later>,
    /// states at each `return`
    ends: Vec<State>,
    /// objects that others can see
    out: HashMap<u32, Vec<Place>>,
    /// objects made in the function, up to this number
    first: u32,
    loops: usize,
}

fn library(line: u32) -> bool {
    line >> 20 == 1
}

fn plain(t: &Ty) -> bool {
    matches!(t, Ty::Int | Ty::Float | Ty::Char | Ty::Sized(_) | Ty::F32 | Ty::Unit(_) | Ty::Bool | Ty::Str | Ty::Void | Ty::Never)
}

/// The mistakes in `prog`.
/// `idle`: also look at code that nothing runs yet. The second list has what is wrong there, unless the first has something.
pub fn check(prog: &Program, globals: HashMap<u32, String>, parents: &HashMap<String, String>, free: &HashSet<u32>, own: &HashSet<String>, idle: bool) -> (Vec<FireflyError>, Vec<FireflyError>) {
    // (on a stack of its own: calls are followed into each other)
    std::thread::scope(|s| std::thread::Builder::new().stack_size(512 << 20).spawn_scoped(s, || look(prog, globals, parents, free, own, idle)).ok()?.join().ok()).unwrap_or_default()
}

fn look(prog: &Program, globals: HashMap<u32, String>, parents: &HashMap<String, String>, free: &HashSet<u32>, own: &HashSet<String>, idle: bool) -> (Vec<FireflyError>, Vec<FireflyError>) {
    let known: Vec<Option<Known>> = prog.dbg.fn_names.iter().enumerate().map(|(i, n)| if prog.dbg.fn_lines.get(i).is_some_and(|&l| library(l)) { known(n) } else { None }).collect();
    let starts = starters(prog, &known, |k| matches!(k, Known::Start | Known::ForEach | Known::MapEach | Known::Serve));
    // functions that give a server something to do, but maybe do not start it
    let registers = if idle { starters(prog, &known, |k| k == Known::Register) } else { Vec::new() };
    let runs = starts[prog.main];
    if !runs && !idle {
        return Default::default();
    }
    let mut std_globals = vec![false; prog.globals.len()];
    let mut written = HashSet::new();
    let mut w = Walk {
        prog,
        known,
        starts,
        classes: HashMap::new(),
        parents,
        sizes: prog.adts.iter().filter_map(|(t, i)| match (t, i) {
            (Ty::Adt(n, _), AdtInfo::Struct { fields, .. }) => Some((n.clone(), fields.len())),
            _ => None,
        }).collect(),
        trusted: Vec::new(),
        names: Vec::new(),
        written: HashSet::new(),
        done: HashMap::new(),
        going: HashSet::new(),
        stored: HashMap::new(),
        made: 0,
        visited: HashSet::new(),
        root: None,
        depth: 0,
        kept: 0,
        found: Vec::new(),
        seen: HashSet::new(),
        std_globals: Vec::new(),
        globals,
        called: HashMap::new(),
        kinds: HashMap::new(),
        own,
        free,
    };
    for f in &prog.funcs {
        crate::gpromote::stmts(&f.body, &mut |s| match s {
            TStmt::SetField { obj, idx, .. } => {
                let (c, i) = w.field_of(&obj.ty, *idx);
                written.insert((c, i as u16));
            }
            TStmt::SetGlobal(g, e) if library(e.line) => std_globals[*g] = true,
            _ => {}
        });
    }
    w.written = written;
    w.std_globals = std_globals;
    // twice: the second time it is known which closures were stored for later, and what recursive functions do
    for round in 0..2 {
        w.found.clear();
        w.seen.clear();
        if round > 0 {
            w.done.clear();
        }
        if runs {
            w.summary(prog.main, Vec::new());
        }
    }
    let found = std::mem::take(&mut w.found);
    if !idle || !found.is_empty() {
        return (found, Vec::new());
    }
    // what would happen if the servers that are set up here were started, and if somebody called the functions that nobody calls
    let mut roots = Vec::new();
    if registers[prog.main] {
        roots.push(prog.main);
    }
    let inner = lambdas(prog);
    roots.extend((0..prog.funcs.len()).filter(|&i| i != prog.main && !w.visited.contains(&i) && !inner.contains(&i) && !prog.dbg.fn_lines.get(i).is_none_or(|&l| library(l)) && (w.starts[i] || registers[i])));
    for r in roots {
        w.done.clear();
        w.root = Some(r);
        w.summary(r, Vec::new());
    }
    (found, std::mem::take(&mut w.found))
}

/// Functions that are written inside others: they are looked at where they are made.
fn lambdas(prog: &Program) -> HashSet<usize> {
    fn look(e: &TExpr, out: &mut HashSet<usize>) {
        if let TK::MakeClosure { func, .. } = &e.kind {
            out.insert(*func);
        }
        if let TK::Block(ss, _) = &e.kind {
            look_all(ss, out);
        }
        for k in crate::gpromote::kids(e) {
            look(k, out);
        }
    }
    fn look_all(ss: &[TStmt], out: &mut HashSet<usize>) {
        for s in ss {
            exprs(s).into_iter().for_each(|e| look(e, out));
            if let TStmt::While(_, b) | TStmt::For { body: b, .. } = s {
                look_all(b, out);
            }
        }
    }
    let mut out = HashSet::new();
    prog.funcs.iter().for_each(|f| look_all(&f.body, &mut out));
    out
}

fn known(name: &str) -> Option<Known> {
    // `spawn<int>`, `Channel<int>.send`
    let mut plain_name = String::new();
    let mut deep = 0;
    for c in name.chars() {
        match c {
            '<' => deep += 1,
            '>' => deep -= 1,
            _ if deep == 0 => plain_name.push(c),
            _ => {}
        }
    }
    Some(match plain_name.as_str() {
        "spawn" | "go" | "spawn_light" | "go_light" => Known::Start,
        "parallel_for" => Known::ForEach,
        "parallel_map" => Known::MapEach,
        "Thread.join" | "Thread.await" | "LightTask.join" | "LightTask.await" => Known::Join,
        "join_all" => Known::JoinAll,
        "Mutex.lock" | "RwLock.write_lock" => Known::Lock { shared: false },
        "RwLock.read_lock" => Known::Lock { shared: true },
        "Mutex.unlock" | "RwLock.write_unlock" => Known::Unlock { shared: false },
        "RwLock.read_unlock" => Known::Unlock { shared: true },
        "Mutex.try_lock" => Known::TryLock,
        "Channel.send" | "Channel.try_send" => Known::Send,
        "Channel.recv" | "Channel.try_recv" | "Channel.recv_for" => Known::Receive,
        "Server.listen" | "Server.listen_tls" | "Server.start" | "Server.start_tls" | "Server.serve" => Known::Serve,
        "WaitGroup.done" => Known::Done,
        "WaitGroup.wait" => Known::WaitAll,
        n if n.starts_with("Condition.") || n.starts_with("Atomic.") || n.starts_with("WaitGroup.") || n.starts_with("Log.") => Known::Nothing,
        n if n.starts_with("Server.") => Known::Register,
        n if n.starts_with("WebSocket.") => Known::Listen,
        _ => return None,
    })
}

/// Which functions call one of those that `which` picks, by themselves or through others.
fn starters(prog: &Program, known: &[Option<Known>], which: impl Fn(Known) -> bool) -> Vec<bool> {
    let n = prog.funcs.len();
    let mut callers: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut slot_callers: Vec<Vec<usize>> = vec![Vec::new(); prog.n_slots];
    let mut yes: Vec<bool> = known.iter().map(|k| k.is_some_and(&which)).collect();
    yes.resize(n, false);
    fn look(e: &TExpr, f: usize, callers: &mut [Vec<usize>], slots: &mut [Vec<usize>]) {
        match &e.kind {
            TK::Call(FnRef::Done(g), _) | TK::MakeClosure { func: g, .. } | TK::FuncValue(FnRef::Done(g)) => callers[*g].push(f),
            TK::CallVirtual { slot, .. } => slots[*slot].push(f),
            TK::Block(ss, _) => look_all(ss, f, callers, slots),
            _ => {}
        }
        for k in crate::gpromote::kids(e) {
            look(k, f, callers, slots);
        }
    }
    fn look_all(ss: &[TStmt], f: usize, callers: &mut [Vec<usize>], slots: &mut [Vec<usize>]) {
        for s in ss {
            for e in exprs(s) {
                look(e, f, callers, slots);
            }
            match s {
                TStmt::While(_, b) | TStmt::For { body: b, .. } => look_all(b, f, callers, slots),
                _ => {}
            }
        }
    }
    for (i, f) in prog.funcs.iter().enumerate() {
        look_all(&f.body, i, &mut callers, &mut slot_callers);
    }
    let mut slots_of: Vec<Vec<usize>> = vec![Vec::new(); n];
    for v in &prog.vtables {
        for (s, f) in v.slots.iter().enumerate() {
            if let Some(f) = f {
                slots_of[*f].push(s);
            }
        }
    }
    let mut todo: Vec<usize> = (0..n).filter(|&i| yes[i]).collect();
    while let Some(f) = todo.pop() {
        for &c in callers[f].iter().chain(slots_of[f].iter().flat_map(|&s| &slot_callers[s])) {
            if !std::mem::replace(&mut yes[c], true) {
                todo.push(c);
            }
        }
    }
    yes
}

fn exprs(s: &TStmt) -> Vec<&TExpr> {
    match s {
        TStmt::Let(_, Some(e)) | TStmt::Set(_, e) | TStmt::SetGlobal(_, e) | TStmt::Expr(e) | TStmt::Return(Some(e)) | TStmt::While(e, _) => vec![e],
        TStmt::SetIndex { arr, idx, val, .. } => vec![arr, idx, val],
        TStmt::SetField { obj, val, .. } => vec![obj, val],
        TStmt::For { start, end, .. } => vec![start, end],
        _ => vec![],
    }
}

fn shape(v: &Val, depth: usize) -> Shape {
    if v.closures.is_empty() || depth > 3 {
        return Shape::Obj;
    }
    Shape::Closures(v.closures.iter().map(|c| (c.func, c.caps.iter().map(|v| shape(v, depth + 1)).collect())).collect())
}

/// The inputs of a function that gets values of these shapes, and what `given` has for each.
fn inputs(s: &Shape, given: Option<&Val>, next: &mut u32, table: &mut Vec<Val>) -> Val {
    match s {
        Shape::Obj => {
            let n = *next;
            *next += 1;
            table.push(given.cloned().unwrap_or_default());
            Val { from: if n < 62 { 1 << n } else { 0 }, ..Val::obj(Place::of(Base::In(n))) }
        }
        Shape::Closures(cs) => {
            let closures = cs
                .iter()
                .enumerate()
                .map(|(i, (func, caps))| {
                    let has = given.and_then(|g| g.closures.get(i));
                    Closure { func: *func, caps: caps.iter().enumerate().map(|(k, s)| inputs(s, has.and_then(|c| c.caps.get(k)), next, table)).collect() }
                })
                .collect();
            Val { closures, ..Val::default() }
        }
    }
}

impl Walk<'_> {
    fn class(&mut self, name: &str) -> u32 {
        if let Some(&c) = self.classes.get(name) {
            return c;
        }
        let c = self.names.len() as u32;
        self.classes.insert(name.to_string(), c);
        self.trusted.push(TRUSTED.contains(&name) || name.starts_with("__") && name != "__Value" && !name.starts_with(MAIN_PREFIX));
        self.names.push(name.to_string());
        c
    }

    /// Field `i` of an object of type `t`: one that a class inherits belongs to the class that declares it.
    fn field_of(&mut self, t: &Ty, i: usize) -> (u32, usize) {
        let Ty::Adt(name, _) = t else { return (self.class(""), i) };
        let mut at = name.as_str();
        // (the fields of the class it extends come first)
        while let Some(up) = self.parents.get(at).filter(|up| self.sizes.get(*up).is_some_and(|&n| i < n)) {
            at = up;
        }
        let at = at.to_string();
        (self.class(&at), i)
    }

    fn new_kind(&mut self, t: &Ty) -> Place {
        let o = self.new_obj();
        if let (Ty::Adt(n, _), Base::Made(m)) = (t, o.base) {
            let c = self.class(n);
            self.kinds.insert(m, c);
        }
        o
    }

    fn new_obj(&mut self) -> Place {
        self.made += 1;
        Place::of(Base::Made(self.made))
    }

    fn summary(&mut self, func: usize, shapes: Vec<Shape>) -> Rc<Summary> {
        let key = (func, shapes);
        if let Some(s) = self.done.get(&key) {
            return s.clone();
        }
        // recursion: what the first round found out, or nothing yet
        if self.depth > 100 || !self.going.insert(key.clone()) {
            return Rc::default();
        }
        self.depth += 1;
        let s = Rc::new(self.function(func, &key.1));
        self.depth -= 1;
        self.going.remove(&key);
        self.done.insert(key, s.clone());
        s
    }

    fn function(&mut self, id: usize, shapes: &[Shape]) -> Summary {
        let prog = self.prog;
        let f = &prog.funcs[id];
        let mut st = State::default();
        let mut n = 0;
        let mut table = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let v = inputs(shapes.get(i).unwrap_or(&Shape::Obj), None, &mut n, &mut table);
            Rc::make_mut(&mut st.vars).insert(*p, v);
        }
        let mut fun = Fun { id, does: Vec::new(), seen: HashSet::new(), ret: Val::default(), stores: Vec::new(), gives: Vec::new(), joins: Vec::new(), signals: Vec::new(), waits: Vec::new(), later: Vec::new(), ends: Vec::new(), out: HashMap::new(), first: self.made, loops: 0 };
        self.visited.insert(id);
        self.block(&f.body, &mut st, &mut fun);
        for e in std::mem::take(&mut fun.ends) {
            join_states(&mut st, e);
        }
        if self.root == Some(id) && !st.serves {
            let line = f.body.iter().rev().flat_map(exprs).map(|e| e.line).find(|&l| l != 0 && !library(l)).unwrap_or(0);
            self.serve_all(line, &mut st, &mut fun);
        }
        let first = fun.first;
        let mine = |b: Base| matches!(b, Base::Made(n) if n > first);
        // what nobody else can see is nobody else's business
        let mut shown: HashSet<u32> = fun.out.keys().copied().collect();
        let mut look: Vec<Place> = fun.ret.objs.iter().copied().collect();
        look.extend(st.tasks.iter().flat_map(|t| t.does.iter().map(|a| a.at)));
        while let Some(p) = look.pop() {
            if let Base::Made(m) = p.base {
                shown.insert(m);
            }
        }
        let out = &fun.out;
        fun.does.retain(|a| !mine(a.at.base) || matches!(a.at.base, Base::Made(m) if out.contains_key(&m)));
        let mut stores = std::mem::take(&mut fun.stores);
        for (p, v) in st.holds.iter() {
            if mine(p.base) && matches!(p.base, Base::Made(m) if shown.contains(&m)) {
                stores.push((*p, v.clone()));
            }
        }
        stores.truncate(200);
        Summary { does: fun.does, tasks: st.tasks, ret: fun.ret, stores, takes: st.locks, gives: fun.gives, handlers: st.handlers, serves: st.serves, joins: fun.joins, signals: fun.signals, waits: fun.waits, later: fun.later }
    }

    fn block(&mut self, ss: &[TStmt], st: &mut State, f: &mut Fun) {
        for s in ss {
            if st.over {
                break;
            }
            self.stmt(s, st, f);
        }
    }

    fn stmt(&mut self, s: &TStmt, st: &mut State, f: &mut Fun) {
        match s {
            TStmt::Let(v, e) => {
                let x = e.as_ref().map(|e| self.expr(e, st, f)).unwrap_or_default();
                if let Some(n) = self.prog.dbg.var_names.get(f.id).and_then(|n| n.get(*v)).filter(|n| !n.is_empty()) {
                    for o in &x.objs {
                        if let Base::Made(m) = o.base {
                            self.called.entry(m).or_insert_with(|| n.clone());
                        }
                    }
                }
                Rc::make_mut(&mut st.vars).insert(*v, x);
            }
            TStmt::Set(v, e) => {
                let x = self.expr(e, st, f);
                // (another turn of the loop, or another branch, may still have the old value)
                if f.loops > 0 && !(x.closures.is_empty() && x.objs.is_empty()) {
                    Rc::make_mut(&mut st.vars).entry(*v).or_default().add(&x);
                } else {
                    Rc::make_mut(&mut st.vars).insert(*v, x);
                }
            }
            TStmt::SetGlobal(g, e) => {
                let x = self.expr(e, st, f);
                let at = Place::of(Base::Global(*g as u32));
                self.touch(at, true, 0, e.line, st, f);
                self.store(at, x, &e.ty, st, f);
            }
            TStmt::SetIndex { arr, idx, op, val, line } => {
                let a = self.expr(arr, st, f);
                let i = self.expr(idx, st, f);
                let x = self.expr(val, st, f);
                for o in a.objs {
                    // a map moves its entries, a list or array keeps each where it is
                    let own = a.chosen | if matches!(arr.ty, Ty::Map(..)) { 0 } else { i.from };
                    if op.is_some() {
                        self.touch(o.elem(), false, own, *line, st, f);
                    }
                    self.touch(o.elem(), true, own, *line, st, f);
                    self.store(o.elem(), x.clone(), &val.ty, st, f);
                }
            }
            TStmt::SetField { obj, idx, val } => {
                let o = self.expr(obj, st, f);
                let o_chosen = o.chosen;
                let x = self.expr(val, st, f);
                let (c, i) = self.field_of(&obj.ty, *idx);
                for o in o.objs {
                    let at = o.field(c, i);
                    let line = if val.line != 0 { val.line } else { obj.line };
                    self.touch(at, true, o_chosen, line, st, f);
                    self.store(at, x.clone(), &val.ty, st, f);
                }
            }
            TStmt::Expr(e) => {
                self.expr(e, st, f);
            }
            TStmt::While(c, b) => {
                self.expr(c, st, f);
                let turns = self.turns(f);
                f.loops += 1;
                for _ in 0..turns {
                    self.block(b, st, f);
                    st.over = false;
                    self.expr(c, st, f);
                }
                f.loops -= 1;
            }
            TStmt::For { var, start, end, body, .. } => {
                let a = self.expr(start, st, f);
                let b = self.expr(end, st, f);
                let v = Val { from: a.from | b.from, ..Val::default() };
                let turns = self.turns(f);
                f.loops += 1;
                for _ in 0..turns {
                    Rc::make_mut(&mut st.vars).insert(*var, v.clone());
                    self.block(body, st, f);
                    st.over = false;
                }
                f.loops -= 1;
            }
            TStmt::Return(e) => {
                if let Some(e) = e {
                    let x = self.expr(e, st, f);
                    f.ret.add(&x);
                }
                f.ends.push(st.clone());
                st.over = true;
            }
            TStmt::Break | TStmt::Continue | TStmt::BreakN(_) | TStmt::ContinueN(_) => st.over = true,
        }
    }

    /// A loop that starts tasks is walked twice, so that those of one turn meet those of the next.
    fn turns(&self, f: &Fun) -> usize {
        if self.starts[f.id] && f.loops < 2 {
            2
        } else {
            1
        }
    }

    /// Keep `v` at the place `at`.
    fn store(&mut self, at: Place, v: Val, ty: &Ty, st: &mut State, f: &mut Fun) {
        if plain(ty) || v.objs.is_empty() && v.closures.is_empty() {
            return;
        }
        for c in &v.closures {
            let t = self.stored.entry(ty.clone()).or_default();
            if !t.contains(&c.func) {
                t.push(c.func);
            }
        }
        let outside = match at.base {
            Base::Made(m) => f.out.contains_key(&m) || m <= f.first,
            _ => true,
        };
        if outside {
            self.show(&v, at, st, f);
            f.stores.push((at, v.clone()));
        }
        Rc::make_mut(&mut st.holds).entry(at).or_default().add(&v);
    }

    /// Others can now get at `v` through `at`, and at all that it holds.
    fn show(&mut self, v: &Val, at: Place, st: &State, f: &mut Fun) {
        let mut look: Vec<(&Val, Place)> = vec![(v, at)];
        let mut seen = HashSet::new();
        while let Some((v, at)) = look.pop() {
            for o in &v.objs {
                let Base::Made(m) = o.base else { continue };
                let ways = f.out.entry(m).or_default();
                if !ways.contains(&at) && ways.len() < 8 {
                    ways.push(at);
                }
                if seen.insert(m) {
                    look.extend(st.holds.iter().filter(|(p, _)| p.base == o.base).map(|(p, v)| (v, p.on(at))));
                }
            }
            look.extend(v.closures.iter().flat_map(|c| &c.caps).map(|x| (x, Place::of(Base::Heap))));
        }
    }

    /// The value at a place.
    fn load(&mut self, at: Place, ty: &Ty, st: &State) -> Val {
        if plain(ty) {
            return Val::default();
        }
        let mut v = Val::obj(at);
        if let Some(h) = st.holds.get(&at) {
            v.add(h);
        }
        v
    }

    /// Is a place none of the user's business, or safe by itself?
    fn ignored(&self, at: Place) -> bool {
        if let Some((c, i)) = at.field {
            if self.trusted[c as usize] || at.base == Base::Heap && !self.own.contains(&self.names[c as usize]) {
                return true;
            }
            if at.elems == 0 && !at.deep && !self.written.contains(&(c, i)) {
                return true;
            }
        }
        match at.base {
            Base::Global(g) => self.std_globals[g as usize],
            Base::Heap => at.field.is_none(),
            _ => false,
        }
    }

    fn touch(&mut self, at: Place, write: bool, own: u64, line: u32, st: &State, f: &mut Fun) {
        if self.ignored(at) || self.free.contains(&line) {
            return;
        }
        let a = Access { at, write, own, locks: st.locks.clone(), line };
        self.meet(&a, st, f);
        if f.seen.insert(a.clone()) && f.does.len() < 4000 {
            f.does.push(a);
        }
    }

    /// Compare an access with what the running tasks do.
    fn meet(&mut self, a: &Access, st: &State, f: &Fun) {
        for t in &st.tasks {
            for b in t.does.iter() {
                if self.clash(a, b, st, f) {
                    self.report(a, b, t.site);
                }
            }
        }
    }

    fn clash(&self, a: &Access, b: &Access, st: &State, f: &Fun) -> bool {
        if !a.write && !b.write || a.at.deep && b.at.deep {
            return false;
        }
        // (most pairs end here)
        if !a.at.deep && !b.at.deep && a.at.field.is_some() && b.at.field.is_some() && (a.at.field != b.at.field || a.at.elems != b.at.elems) {
            return false;
        }
        if a.locks.iter().any(|x| b.locks.iter().any(|y| !(x.shared && y.shared) && self.same(x.at, y.at, st, f))) {
            return false;
        }
        self.same(a.at, b.at, st, f)
    }

    fn same(&self, a: Place, b: Place, st: &State, f: &Fun) -> bool {
        let all = |p: Place| -> Vec<Place> {
            let mut v = vec![p];
            if let Base::Made(m) = p.base {
                if let Some(ways) = f.out.get(&m) {
                    v.extend(ways.iter().map(|w| p.on(*w)));
                }
            }
            v
        };
        let (xs, ys) = (all(a), all(b));
        if xs.iter().any(|x| ys.iter().any(|y| same_place(*x, *y))) {
            return true;
        }
        // two ways to one object: `a.log.lines` and `b.log.lines`
        if a.base == b.base || a.field != b.field || a.elems != b.elems || a.deep || b.deep {
            return false;
        }
        let whole = |p: Place| Place { elems: 0, ..p };
        let direct = |p: Place| st.holds.get(&whole(p)).map(|v| v.objs.clone()).unwrap_or_else(|| BTreeSet::from([whole(p)]));
        if a.elems > 0 && direct(a).intersection(&direct(b)).next().is_some() {
            return true;
        }
        let Some((class, _)) = a.field else { return false };
        let (x, y) = (self.reach(a.base, st), self.reach(b.base, st));
        x.intersection(&y).any(|m| self.kinds.get(m).is_some_and(|&k| self.is_a(k, class)))
    }

    fn is_a(&self, class: u32, of: u32) -> bool {
        self.extends(&self.names[class as usize], &self.names[of as usize])
    }

    fn extends(&self, class: &str, of: &str) -> bool {
        let mut at = class;
        loop {
            if at == of {
                return true;
            }
            match self.parents.get(at) {
                Some(up) => at = up,
                None => return false,
            }
        }
    }

    /// The objects that can be reached from here.
    fn reach(&self, from: Base, st: &State) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        let mut seen = HashSet::from([from]);
        let mut look = vec![from];
        while let Some(b) = look.pop() {
            if let Base::Made(m) = b {
                out.insert(m);
            }
            for (_, v) in st.holds.iter().filter(|(p, _)| p.base == b) {
                look.extend(v.objs.iter().map(|o| o.base).filter(|b| seen.insert(*b)));
            }
        }
        out
    }

    fn report(&mut self, a: &Access, b: &Access, site: u32) {
        // the task's own line is the better place to point at when it is the one that writes
        let (w, o) = if b.write { (b, a) } else { (a, b) };
        let best = |x: u32, y: u32| if library(x) || x == 0 { y } else { x };
        let line = best(w.line, best(o.line, site));
        if library(line) || line == 0 || !self.seen.insert((w.at.field, line)) {
            return;
        }
        let what = self.place_name(w.at);
        let other = best(o.line, site);
        let how = if o.write { "changes" } else { "reads" };
        let elsewhere = if other == line { "several threads can run this line at the same time".to_string() } else { format!("another thread {how} it in line {}", crate::error::line_of(other)) };
        self.found.push(FireflyError::new(line, 0, format!("{what} is changed here while {elsewhere}; {}, or give each thread its own data", if other == line { "hold a Mutex" } else { "hold the same Mutex in both places" })));
    }

    fn place_name(&self, at: Place) -> String {
        if let Some((c, i)) = at.field {
            let class = &self.names[c as usize];
            let field = self.prog.adts.iter().find_map(|(t, info)| match (t, info) {
                (Ty::Adt(n, _), AdtInfo::Struct { fields, .. }) if n == class => fields.get(i as usize).map(|f| &f.0),
                _ => None,
            });
            if let Some(n) = field.filter(|_| class != "__Value") {
                return format!("'{}.{n}'", shown_name(class));
            }
        }
        match at.base {
            Base::Global(g) => self.globals.get(&g).map_or("a variable".into(), |n| format!("'{}'", shown_name(n))),
            Base::Made(m) if self.called.contains_key(&m) => format!("'{}'", self.called[&m]),
            _ if at.elems > 0 => "a list, map or array".into(),
            _ => "an object".into(),
        }
    }

    fn start(&mut self, t: Task, st: &mut State, f: &Fun) {
        for other in &st.tasks.clone() {
            for a in t.does.iter() {
                for b in other.does.iter() {
                    // two turns of one loop, each with its own number
                    let own = t.site == other.site && a.own & t.own != 0 && b.own & other.own != 0;
                    if !own && self.clash(a, b, st, f) {
                        self.report(a, b, t.site);
                    }
                }
            }
        }
        if t.many {
            for (i, a) in t.does.iter().enumerate() {
                for b in &t.does[i..] {
                    let own = a.own & t.own != 0 && b.own & t.own != 0;
                    if !own && self.clash(a, b, st, f) {
                        self.report(a, b, t.site);
                    }
                }
            }
        }
        st.tasks.push(t);
    }

    fn expr(&mut self, e: &TExpr, st: &mut State, f: &mut Fun) -> Val {
        match &e.kind {
            TK::Int(_) | TK::Float(_) | TK::Bool(_) | TK::Str(_) | TK::Unit => Val::default(),
            TK::Var(v) => st.vars.get(v).cloned().unwrap_or_default(),
            TK::Global(g) => {
                let at = Place::of(Base::Global(*g as u32));
                self.touch(at, false, 0, e.line, st, f);
                self.load(at, &e.ty, st)
            }
            TK::Neg(a) | TK::Not(a) | TK::Conv(a) | TK::Wrap(a) | TK::IntToFloat(a) | TK::FloatToInt(a) | TK::InBounds(a) => self.expr(a, st, f),
            TK::Bin(_, a, b) => {
                let x = self.expr(a, st, f);
                let y = self.expr(b, st, f);
                Val { from: x.from | y.from, ..Val::default() }
            }
            TK::ArrBin(_, _, a, b) => {
                for x in [a, b] {
                    let v = self.expr(x, st, f);
                    self.read_all(&v, e.line, st, f);
                }
                Val::obj(self.new_obj())
            }
            TK::And(a, b) | TK::Or(a, b) => {
                self.expr(a, st, f);
                self.expr(b, st, f);
                Val::default()
            }
            TK::If(c, a, b) => {
                self.expr(c, st, f);
                let mut other = st.clone();
                if let Some(l) = self.tried(c, st, f) {
                    st.locks.push(l);
                }
                let x = self.expr(a, st, f);
                let y = self.expr(b, &mut other, f);
                join_states(st, other);
                x.with(&y)
            }
            TK::Match { scrut, arms } => {
                let v = self.expr(scrut, st, f);
                let before = st.clone();
                let mut out = Val::default();
                let mut first = true;
                for arm in arms {
                    let mut s = before.clone();
                    self.bind(&arm.pat, &v, scrut.line, &mut s, f);
                    if let Some(g) = &arm.guard {
                        self.expr(g, &mut s, f);
                    }
                    let x = self.expr(&arm.body, &mut s, f);
                    out.add(&x);
                    if std::mem::replace(&mut first, false) {
                        *st = s;
                    } else {
                        join_states(st, s);
                    }
                }
                out
            }
            TK::Block(ss, r) => {
                self.block(ss, st, f);
                if st.over {
                    return Val::default();
                }
                self.expr(r, st, f)
            }
            TK::Field(o, i) => {
                let v = self.expr(o, st, f);
                let (c, i) = self.field_of(&o.ty, *i);
                let mut out = Val { from: v.from, chosen: v.chosen, ..Val::default() };
                for o in v.objs {
                    let at = o.field(c, i);
                    self.touch(at, false, v.chosen, e.line, st, f);
                    out.add(&self.load(at, &e.ty, st));
                }
                out
            }
            TK::Index(a, i) => {
                let v = self.expr(a, st, f);
                let i = self.expr(i, st, f);
                self.element(&v, &i, &e.ty, e.line, st, f)
            }
            TK::ArrLit(xs) => {
                let o = self.new_obj();
                for x in xs {
                    let v = self.expr(x, st, f);
                    self.store(o.elem(), v, &x.ty, st, f);
                }
                Val::obj(o)
            }
            TK::StructNew(xs) => {
                let o = self.new_kind(&e.ty);
                for (i, x) in xs.iter().enumerate() {
                    let v = self.expr(x, st, f);
                    let (c, i) = self.field_of(&e.ty, i);
                    self.store(o.field(c, i), v, &x.ty, st, f);
                }
                Val::obj(o)
            }
            // tuples and enums never change: they are what they hold
            TK::TupleNew(xs) | TK::EnumNew { fields: xs, .. } => {
                let mut out = Val::default();
                for x in xs {
                    let v = self.expr(x, st, f);
                    if !plain(&x.ty) {
                        out.add(&v);
                    }
                }
                out
            }
            TK::ClassAlloc => Val::obj(self.new_kind(&e.ty)),
            TK::FuncValue(FnRef::Done(g)) => Val { closures: vec![Closure { func: *g, caps: vec![] }], ..Val::default() },
            TK::FuncValue(_) => Val::default(),
            TK::MakeClosure { func, captures } => {
                let mut caps: Vec<Val> = captures.iter().map(|c| self.expr(c, st, f)).collect();
                caps.iter_mut().for_each(|v| v.trim(3));
                Val { closures: vec![Closure { func: *func, caps }], ..Val::default() }
            }
            TK::Call(FnRef::Done(g), args) => {
                let vals: Vec<Val> = args.iter().map(|a| self.expr(a, st, f)).collect();
                self.call(*g, vals, args, e, st, f)
            }
            TK::Call(_, args) => {
                for a in args {
                    self.expr(a, st, f);
                }
                Val::default()
            }
            TK::CallVirtual { slot, args } => {
                let vals: Vec<Val> = args.iter().map(|a| self.expr(a, st, f)).collect();
                let mut funcs: Vec<usize> = self.prog.vtables.iter().filter_map(|v| v.slots[*slot]).collect();
                funcs.sort();
                funcs.dedup();
                self.any_of(&funcs, st, f, |w, g, st, f| w.call(g, vals.clone(), args, e, st, f))
            }
            TK::CallClosure(c, args) => {
                let c_val = self.expr(c, st, f);
                let vals: Vec<Val> = args.iter().map(|a| self.expr(a, st, f)).collect();
                let to = c_val.closures;
                if to.is_empty() {
                    let mut out = Val::default();
                    for at in c_val.objs {
                        out.add(&self.run_kept(Later { at, ty: c.ty.clone(), args: vals.clone(), locks: vec![], line: e.line }, st, f));
                    }
                    return if plain(&e.ty) { Val::default() } else { out.with(&Val::obj(self.new_obj())) };
                }
                self.any_of(&(0..to.len()).collect::<Vec<_>>(), st, f, |w, i, st, f| w.run(&to[i], vals.clone(), e.line, st, f))
            }
            TK::Intr(i, args) => self.intrinsic(i, args, e, st, f),
        }
    }

    /// One of these happens.
    fn any_of(&mut self, funcs: &[usize], st: &mut State, f: &mut Fun, mut go: impl FnMut(&mut Self, usize, &mut State, &mut Fun) -> Val) -> Val {
        let before = st.clone();
        let mut out = Val::default();
        for (k, &g) in funcs.iter().enumerate() {
            if k == 0 {
                out.add(&go(self, g, st, f));
            } else {
                let mut s = before.clone();
                out.add(&go(self, g, &mut s, f));
                join_states(st, s);
            }
        }
        out
    }

    /// Call the function that is kept at a place.
    fn run_kept(&mut self, l: Later, st: &mut State, f: &mut Fun) -> Val {
        // (it may well call itself)
        if self.kept >= 3 {
            return Val::default();
        }
        let mut to = st.holds.get(&l.at).map(|v| v.closures.clone()).unwrap_or_default();
        if to.is_empty() {
            if matches!(l.at.base, Base::In(_)) && f.later.len() < 200 {
                let mut l = l;
                l.locks.extend(st.locks.iter().copied());
                f.later.push(l);
                return Val::default();
            }
            // any that was ever kept
            let funcs = self.stored.get(&l.ty).cloned().unwrap_or_default();
            to = funcs.into_iter().map(|func| Closure { func, caps: self.unknown_caps(func) }).collect();
        }
        let n = st.locks.len();
        st.locks.extend(l.locks.iter().copied());
        self.kept += 1;
        let out = self.any_of(&(0..to.len()).collect::<Vec<_>>(), st, f, |w, i, st, f| w.run(&to[i], l.args.clone(), l.line, st, f));
        self.kept -= 1;
        st.locks.truncate(n);
        out
    }

    fn unknown_caps(&self, func: usize) -> Vec<Val> {
        let mut n = 0;
        crate::gpromote::stmts(&self.prog.funcs[func].body, &mut |s| {
            if let TStmt::Let(_, Some(TExpr { kind: TK::Intr(Intr::EnvLoad(k), _), .. })) = s {
                n = n.max(k + 1);
            }
        });
        vec![Val::obj(Place::of(Base::Heap)); n]
    }

    /// `if m.try_lock() { ... }`
    fn tried(&mut self, c: &TExpr, st: &mut State, f: &mut Fun) -> Option<Lock> {
        let TK::Call(FnRef::Done(g), args) = &c.kind else { return None };
        if self.known.get(*g) != Some(&Some(Known::TryLock)) {
            return None;
        }
        let m = self.expr(&args[0], st, f);
        m.objs.iter().next().map(|&at| Lock { at, shared: false })
    }

    fn element(&mut self, v: &Val, i: &Val, ty: &Ty, line: u32, st: &mut State, f: &mut Fun) -> Val {
        let mut out = Val { from: v.from | i.from, chosen: v.chosen | i.from, ..Val::default() };
        for o in &v.objs {
            self.touch(o.elem(), false, i.from | v.chosen, line, st, f);
            out.add(&self.load(o.elem(), ty, st));
        }
        out
    }

    fn read_all(&mut self, v: &Val, line: u32, st: &State, f: &mut Fun) {
        for o in &v.objs {
            self.touch(o.elem(), false, v.chosen, line, st, f);
        }
    }

    fn bind(&mut self, p: &TPatN, v: &Val, line: u32, st: &mut State, f: &mut Fun) {
        match &p.pat {
            TPat::Bind(x) => {
                Rc::make_mut(&mut st.vars).insert(*x, v.clone());
            }
            TPat::Variant { fields, .. } | TPat::Tuple(fields) => {
                for p in fields {
                    self.bind(p, v, line, st, f);
                }
            }
            _ => {}
        }
    }

    fn intrinsic(&mut self, i: &Intr, args: &[TExpr], e: &TExpr, st: &mut State, f: &mut Fun) -> Val {
        let vals: Vec<Val> = args.iter().map(|a| self.expr(a, st, f)).collect();
        let fresh = |w: &mut Self| if plain(&e.ty) { Val { from: vals.iter().fold(0, |a, v| a | v.from), ..Val::default() } } else { Val::obj(w.new_obj()) };
        match i {
            Intr::EnvLoad(k) => {
                // (the variable of the closure itself stands for all it captured)
                match vals.first().and_then(|v| v.closures.first()) {
                    Some(c) => c.caps.get(*k).cloned().unwrap_or_default(),
                    None => Val::default(),
                }
            }
            Intr::ArrLen => Val::default(), // it never changes
            Intr::ListLen => {
                self.read_all(&vals[0], e.line, st, f);
                Val::default()
            }
            Intr::ListGet => self.element(&vals[0], &vals[1], &e.ty, e.line, st, f),
            Intr::ListSet => {
                for o in &vals[0].objs {
                    self.touch(o.elem(), true, vals[1].from | vals[0].chosen, e.line, st, f);
                    self.store(o.elem(), vals[2].clone(), &args[2].ty, st, f);
                }
                Val::default()
            }
            Intr::ListSort => {
                for o in &vals[0].objs {
                    self.touch(o.elem(), true, 0, e.line, st, f);
                }
                Val::default()
            }
            Intr::Rt(name, _) => self.runtime(name, &vals, args, e, st, f),
            Intr::ToStr(_) | Intr::EqOp(_) | Intr::HashOp | Intr::Print { .. } => {
                for (v, a) in vals.iter().zip(args) {
                    if !plain(&a.ty) {
                        self.read_all(v, e.line, st, f);
                    }
                }
                Val::default()
            }
            _ => fresh(self),
        }
    }

    /// A function of the runtime.
    fn runtime(&mut self, name: &str, vals: &[Val], args: &[TExpr], e: &TExpr, st: &mut State, f: &mut Fun) -> Val {
        let name = name.trim_start_matches("firefly_");
        let container = |t: &Ty| matches!(t, Ty::List(_) | Ty::Array(_) | Ty::Map(..));
        let first = args.first().is_some_and(|a| container(&a.ty));
        if name == "class_cast" || name == "keep" {
            return vals[0].clone();
        }
        if name == "take_exception" || !first {
            for (v, a) in vals.iter().zip(args) {
                if container(&a.ty) {
                    self.read_all(v, e.line, st, f);
                }
            }
            if name == "catch" {
                if let Some(c) = vals.first().and_then(|v| v.closures.first()).cloned() {
                    return self.run(&c, vec![], e.line, st, f);
                }
            }
            return if plain(&e.ty) { Val { from: vals.iter().fold(0, |a, v| a | v.from), ..Val::default() } } else { Val::obj(self.new_obj()) };
        }
        let write = ["push", "reserve", "extend", "pop", "insert", "remove", "clear", "set", "sort", "swap", "reverse", "truncate", "fill", "resize"].iter().any(|w| name.contains(w));
        for o in &vals[0].objs {
            self.touch(o.elem(), write, vals[0].chosen, e.line, st, f);
        }
        for (v, a) in vals.iter().zip(args).skip(1) {
            if container(&a.ty) && (name.contains("extend") || name.contains("copy")) {
                self.read_all(v, e.line, st, f);
                let mut inside = Val::default();
                for o in &v.objs {
                    inside.add(&st.holds.get(&o.elem()).cloned().unwrap_or_default());
                }
                for o in &vals[0].objs {
                    self.store(o.elem(), inside.clone(), &e.ty, st, f);
                }
            } else if write && !plain(&a.ty) {
                for o in &vals[0].objs {
                    self.store(o.elem(), v.clone(), &a.ty, st, f);
                }
            }
        }
        if plain(&e.ty) {
            return Val::default();
        }
        let mut inside = Val::default();
        for o in &vals[0].objs {
            inside.add(&self.load(o.elem(), &Ty::List(Box::new(Ty::Int)), st));
        }
        if container(&e.ty) && ["copy", "keys", "values", "slice"].iter().any(|w| name.contains(w)) {
            // a new list with the same things in it
            let o = self.new_obj();
            let el = match &e.ty {
                Ty::List(t) | Ty::Array(t) => (**t).clone(),
                t => t.clone(),
            };
            self.store(o.elem(), inside, &el, st, f);
            return Val::obj(o);
        }
        inside
    }

    /// Call function `g` of the program.
    fn call(&mut self, g: usize, vals: Vec<Val>, args: &[TExpr], e: &TExpr, st: &mut State, f: &mut Fun) -> Val {
        let first_obj = |v: Option<&Val>| v.and_then(|v| v.objs.iter().next().copied());
        match self.known.get(g).copied().flatten() {
            None => self.apply(g, vals, e.line, st, f),
            Some(Known::Nothing) => if plain(&e.ty) { Val::default() } else { Val::obj(self.new_obj()) },
            Some(Known::Done) => {
                f.signals.extend(vals[0].objs.iter());
                Val::default()
            }
            Some(Known::WaitAll) => {
                f.waits.extend(vals[0].objs.iter());
                st.tasks.retain(|t| !t.signals.iter().any(|a| vals[0].objs.iter().any(|b| same_place(*a, *b))));
                Val::default()
            }
            Some(Known::Listen) => {
                for c in vals.iter().flat_map(|v| v.closures.clone()) {
                    self.run(&c, vec![], e.line, st, f);
                }
                if plain(&e.ty) { Val::default() } else { Val::obj(self.new_obj()) }
            }
            Some(Known::Lock { shared }) => {
                if let Some(at) = first_obj(vals.first()) {
                    st.locks.push(Lock { at, shared });
                }
                Val::default()
            }
            Some(Known::Unlock { shared }) => {
                if let Some(at) = first_obj(vals.first()) {
                    let l = Lock { at, shared };
                    match st.locks.iter().rposition(|x| *x == l) {
                        Some(i) => {
                            st.locks.remove(i);
                        }
                        None => f.gives.push(l),
                    }
                }
                Val::default()
            }
            Some(Known::TryLock) => Val::default(),
            Some(Known::Start) => {
                let h = self.new_obj();
                let Base::Made(n) = h.base else { unreachable!() };
                for c in &vals[0].closures {
                    let (does, ret, signals) = self.separately(c, vec![], e.line, st, f);
                    Rc::make_mut(&mut st.holds).entry(h.elem()).or_default().add(&ret);
                    self.start(Task { handle: Some(n), site: e.line, does, own: 1 << 62, many: false, signals }, st, f);
                }
                Val::obj(h)
            }
            Some(k @ (Known::ForEach | Known::MapEach)) => {
                let map = k == Known::MapEach;
                let out = self.new_obj();
                let c = vals.last().cloned().unwrap_or_default();
                for c in &c.closures {
                    // each thread has other elements
                    let el = self.new_obj();
                    let mut x = Val { from: 1 << 63, ..Val::obj(el) };
                    if map {
                        for o in &vals[0].objs {
                            self.touch(o.elem(), false, 0, e.line, st, f);
                            x.add(&self.load(o.elem(), &Ty::Map(Box::new(Ty::Int), Box::new(Ty::Int)), st));
                        }
                    }
                    let given: Vec<Place> = x.objs.iter().copied().collect();
                    let (does, ret, _) = self.separately(c, vec![x], e.line, st, f);
                    let shared: Vec<Access> = does.iter().filter(|a| !(map && given.iter().any(|g| a.at.base == g.base && a.at.field.is_some() && a.at.field != g.field))).cloned().collect();
                    let n = st.tasks.len();
                    self.start(Task { handle: None, site: e.line, does: Rc::new(shared), own: 1 << 63, many: true, signals: vec![] }, st, f);
                    st.tasks.truncate(n);
                    for a in does.iter() {
                        let a = Access { own: 0, ..a.clone() };
                        if f.seen.insert(a.clone()) {
                            f.does.push(a);
                        }
                    }
                    if map {
                        Rc::make_mut(&mut st.holds).entry(out.elem()).or_default().add(&ret);
                    }
                }
                Val::obj(out)
            }
            Some(Known::Join) => {
                let mut out = Val::default();
                for o in &vals[0].objs {
                    self.join(*o, st, f);
                    if let Some(v) = st.holds.get(&o.elem()) {
                        out.add(v);
                    }
                }
                if out == Val::default() && !plain(&e.ty) {
                    out = Val::obj(self.new_obj());
                }
                out
            }
            Some(Known::JoinAll) => {
                for o in &vals[0].objs {
                    self.join(o.elem(), st, f);
                }
                Val::default()
            }
            Some(Known::Send) => {
                // the one who sends must not change it any more
                if args.get(1).is_some_and(|a| !plain(&a.ty)) {
                    let does: Vec<Access> = vals[1].objs.iter().filter(|o| matches!(o.base, Base::Made(_) | Base::Global(_))).map(|o| Access { at: Place { deep: true, ..*o }, write: false, own: 0, locks: vec![], line: e.line }).collect();
                    if !does.is_empty() {
                        st.tasks.push(Task { handle: None, site: e.line, does: Rc::new(does), own: 0, many: false, signals: vec![] });
                    }
                }
                Val::default()
            }
            Some(Known::Receive) => if plain(&e.ty) { Val::default() } else { Val::obj(self.new_obj()) },
            Some(Known::Register) => {
                for (v, a) in vals.iter().zip(args).skip(1) {
                    let mut new: Vec<Closure> = v.closures.clone();
                    // an object with methods for the events of a WebSocket
                    if let Ty::Adt(..) = &a.ty {
                        let Ty::Adt(of, _) = &a.ty else { continue };
                        // (the classes that it can be, when that is known)
                        let kinds: Option<Vec<&str>> = v.objs.iter().map(|o| if let Base::Made(m) = o.base { self.kinds.get(&m).map(|&k| self.names[k as usize].as_str()) } else { None }).collect();
                        for t in self.prog.vtables.iter().filter(|t| matches!(&t.ty, Ty::Adt(n, _) if self.extends(n, of) && kinds.as_ref().is_none_or(|k| k.contains(&n.as_str())))) {
                            for g in t.slots.iter().flatten() {
                                if self.prog.dbg.fn_names[*g].contains(".on_") && !library(self.prog.dbg.fn_lines[*g]) {
                                    new.push(Closure { func: usize::MAX - *g, caps: vec![v.clone()] });
                                }
                            }
                        }
                    }
                    for c in new {
                        if st.serves {
                            self.serve(&c, e.line, st, f);
                        }
                        st.handlers.push(c);
                    }
                    self.show(v, Place::of(Base::Heap), st, f);
                }
                if plain(&e.ty) { Val::default() } else { Val::obj(self.new_obj()) }
            }
            Some(Known::Serve) => {
                self.serve_all(e.line, st, f);
                Val::default()
            }
        }
    }

    fn serve_all(&mut self, line: u32, st: &mut State, f: &mut Fun) {
        st.serves = true;
        for c in st.handlers.clone() {
            self.serve(&c, line, st, f);
        }
    }

    /// The server calls `c`, for many visitors at once.
    fn serve(&mut self, c: &Closure, line: u32, st: &mut State, f: &mut Fun) {
        // each visitor brings a request (and all else that a handler is given) of its own
        let from = self.made;
        let vals = if c.func > usize::MAX / 2 { vec![] } else { self.prog.funcs[c.func].params.iter().skip(1).map(|_| Val::obj(self.new_obj())).collect() };
        let to = self.made;
        let (does, _, signals) = self.separately(c, vals, line, st, f);
        let does = does.iter().filter(|a| !matches!(a.at.base, Base::Made(m) if m > from && m <= to || m > to)).cloned().collect();
        self.start(Task { handle: None, site: line, does: Rc::new(does), own: 0, many: true, signals }, st, f);
    }

    fn join(&mut self, handle: Place, st: &mut State, f: &mut Fun) {
        let mut ends: HashSet<u32> = HashSet::new();
        let mut look = vec![handle];
        let mut seen = HashSet::new();
        while let Some(p) = look.pop() {
            if !seen.insert(p) {
                continue;
            }
            match p.base {
                Base::Made(m) if p.elems == 0 && p.field.is_none() => {
                    ends.insert(m);
                }
                Base::In(_) => f.joins.push(p),
                _ => {}
            }
            if let Some(v) = st.holds.get(&p) {
                look.extend(v.objs.iter().copied());
            }
        }
        st.tasks.retain(|t| !t.handle.is_some_and(|h| ends.contains(&h)));
    }

    /// What `c` does when it runs on its own: its accesses, its result, and which of its inputs belong to it.
    fn separately(&mut self, c: &Closure, vals: Vec<Val>, line: u32, st: &State, f: &mut Fun) -> (Rc<Vec<Access>>, Val, Vec<Place>) {
        let mut s = State { vars: Rc::default(), holds: st.holds.clone(), ..State::default() };
        // numbers that the closure took along are its own
        let mut c = c.clone();
        for v in &mut c.caps {
            v.from |= 1 << 62;
        }
        let mut g = Fun { id: f.id, does: Vec::new(), seen: HashSet::new(), ret: Val::default(), stores: Vec::new(), gives: Vec::new(), joins: Vec::new(), signals: Vec::new(), waits: Vec::new(), later: Vec::new(), ends: Vec::new(), out: f.out.clone(), first: f.first, loops: 0 };
        let ret = self.run(&c, vals, line, &mut s, &mut g);
        // tasks that it leaves behind go on as long as it does
        let mut does = g.does;
        for t in &s.tasks {
            does.extend(t.does.iter().cloned());
        }
        (Rc::new(does), ret, g.signals)
    }

    fn run(&mut self, c: &Closure, args: Vec<Val>, line: u32, st: &mut State, f: &mut Fun) -> Val {
        // a method of an object, as a handler
        if c.func > usize::MAX / 2 {
            let g = usize::MAX - c.func;
            let mut vals = vec![c.caps[0].clone()];
            vals.resize_with(self.prog.funcs[g].params.len(), || Val::obj(self.new_obj()));
            return self.apply(g, vals, line, st, f);
        }
        let n = self.prog.funcs[c.func].params.len();
        let mut vals = Vec::with_capacity(n);
        if n > args.len() {
            vals.push(Val { closures: vec![c.clone()], ..Val::default() });
        }
        vals.extend(args);
        vals.resize_with(n, || Val::obj(self.new_obj()));
        self.apply(c.func, vals, line, st, f)
    }

    /// Put what function `g` does in place of its call.
    fn apply(&mut self, g: usize, vals: Vec<Val>, line: u32, st: &mut State, f: &mut Fun) -> Val {
        let shapes: Vec<Shape> = vals.iter().map(|v| shape(v, 0)).collect();
        let mut table = Vec::new();
        let mut n = 0;
        for (s, v) in shapes.iter().zip(&vals) {
            inputs(s, Some(v), &mut n, &mut table);
        }
        let s = self.summary(g, shapes);
        let mut new: HashMap<u32, Place> = HashMap::new();
        let mut put = Put { table: &table, new: &mut new };
        // objects that the function made are new ones at each call
        let mut stores = Vec::new();
        for (p, v) in &s.stores {
            let v = put.val(v, self);
            stores.extend(put.places(*p, self).into_iter().map(|p| (p, v.clone())));
        }
        let mut does = Vec::new();
        for a in &s.does {
            for a in put.access(a, self) {
                does.push(a);
            }
        }
        let mut tasks = Vec::new();
        for t in &s.tasks {
            let d: Vec<Access> = t.does.iter().flat_map(|a| put.access(a, self)).collect();
            let handle = t.handle.map(|h| match put.places(Place::of(Base::Made(h)), self)[0].base {
                Base::Made(m) => m,
                _ => h,
            });
            let signals = t.signals.iter().flat_map(|p| put.places(*p, self)).collect();
            tasks.push(Task { handle, does: Rc::new(d), signals, ..t.clone() });
        }
        let ret = put.val(&s.ret, self);
        let handlers: Vec<Closure> = s.handlers.iter().map(|c| put.closure(c, self)).collect();
        let locks = |ls: &[Lock], put: &mut Put, w: &mut Self| -> Vec<Lock> { ls.iter().filter_map(|l| put.places(l.at, w).first().map(|&at| Lock { at, ..*l })).collect() };
        let takes = locks(&s.takes, &mut put, self);
        let gives = locks(&s.gives, &mut put, self);
        let mut later = Vec::new();
        for l in &s.later {
            let args: Vec<Val> = l.args.iter().map(|v| put.val(v, self)).collect();
            let locks = locks(&l.locks, &mut put, self);
            for at in put.places(l.at, self) {
                later.push(Later { at, ty: l.ty.clone(), args: args.clone(), locks: locks.clone(), line: if library(l.line) { line } else { l.line } });
            }
        }
        let joins: Vec<Place> = s.joins.iter().flat_map(|p| put.places(*p, self)).collect();
        f.signals.extend(s.signals.iter().flat_map(|p| put.places(*p, self)));
        let waits: Vec<Place> = s.waits.iter().flat_map(|p| put.places(*p, self)).collect();
        // where the user's program calls the library, that line says more than one in the library
        for mut a in does {
            if self.ignored(a.at) {
                continue;
            }
            if library(a.line) && !library(line) {
                a.line = line;
            }
            a.locks.extend(st.locks.iter().copied());
            a.locks.sort();
            a.locks.dedup();
            self.meet(&a, st, f);
            if f.seen.insert(a.clone()) && f.does.len() < 4000 {
                f.does.push(a);
            }
        }
        for (p, v) in stores {
            let ty = Ty::Tuple(vec![]);
            self.store(p, v, &ty, st, f);
        }
        for l in later {
            self.run_kept(l, st, f);
        }
        for h in joins {
            self.join(h, st, f);
        }
        st.tasks.retain(|t| !t.signals.iter().any(|a| waits.iter().any(|b| same_place(*a, *b))));
        f.waits.extend(waits);
        for t in tasks {
            let t = Task { site: if library(t.site) { line } else { t.site }, ..t };
            self.start(t, st, f);
        }
        for l in gives {
            match st.locks.iter().rposition(|x| *x == l) {
                Some(i) => {
                    st.locks.remove(i);
                }
                None => f.gives.push(l),
            }
        }
        st.locks.extend(takes);
        for c in handlers {
            if st.serves {
                self.serve(&c, line, st, f);
            }
            st.handlers.push(c);
        }
        if s.serves && !st.serves {
            self.serve_all(line, st, f);
        }
        ret
    }
}

/// Puts what a caller gave in place of the inputs of a function.
struct Put<'a> {
    table: &'a [Val],
    new: &'a mut HashMap<u32, Place>,
}

impl Put<'_> {
    fn places(&mut self, p: Place, w: &mut Walk) -> Vec<Place> {
        match p.base {
            Base::In(n) => self.table.get(n as usize).map(|v| v.objs.iter().map(|o| p.on(*o)).collect()).unwrap_or_default(),
            Base::Made(m) => {
                let o = *self.new.entry(m).or_insert_with(|| {
                    let o = w.new_obj();
                    if let (Some(&k), Base::Made(n)) = (w.kinds.get(&m), o.base) {
                        w.kinds.insert(n, k);
                    }
                    if let (Some(k), Base::Made(n)) = (w.called.get(&m).cloned(), o.base) {
                        w.called.insert(n, k);
                    }
                    o
                });
                vec![p.on(o)]
            }
            _ => vec![p],
        }
    }
    fn chosen(&self, b: Base) -> u64 {
        match b {
            Base::In(n) => self.table.get(n as usize).map_or(0, |v| v.chosen),
            _ => 0,
        }
    }
    fn from(&self, from: u64) -> u64 {
        let mut out = 0;
        for (i, v) in self.table.iter().enumerate().take(62) {
            if from >> i & 1 != 0 {
                out |= v.from;
            }
        }
        out | from & (3 << 62)
    }
    fn val(&mut self, v: &Val, w: &mut Walk) -> Val {
        Val { objs: v.objs.iter().flat_map(|p| self.places(*p, w)).collect(), closures: v.closures.iter().map(|c| self.closure(c, w)).collect(), from: self.from(v.from), chosen: self.from(v.chosen) | v.objs.iter().fold(0, |a, p| a | self.chosen(p.base)) }
    }
    fn closure(&mut self, c: &Closure, w: &mut Walk) -> Closure {
        let mut caps: Vec<Val> = c.caps.iter().map(|v| self.val(v, w)).collect();
        caps.iter_mut().for_each(|v| v.trim(3));
        Closure { func: c.func, caps }
    }
    fn access(&mut self, a: &Access, w: &mut Walk) -> Vec<Access> {
        let own = self.from(a.own) | self.chosen(a.at.base);
        let locks: Vec<Lock> = a.locks.iter().filter_map(|l| self.places(l.at, w).first().map(|&at| Lock { at, ..*l })).collect();
        self.places(a.at, w).into_iter().map(|at| Access { at, own, locks: locks.clone(), ..a.clone() }).collect()
    }
}

/// Can these be the same place?
fn same_place(a: Place, b: Place) -> bool {
    let near = match (a.base, b.base) {
        (x, y) if x == y => true,
        (Base::Heap, Base::Global(_) | Base::In(_)) | (Base::Global(_) | Base::In(_), Base::Heap) => a.field.is_some(),
        _ => false,
    };
    if a.deep || b.deep {
        let (d, o) = if a.deep { (a, b) } else { (b, a) };
        return near && (d.field.is_none() && (o.field.is_some() || o.elems > d.elems) || d.field == o.field && o.elems > d.elems);
    }
    near && a.field == b.field && a.elems == b.elems
}

/// Go on after two ways that a program can take.
fn join_states(a: &mut State, b: State) {
    if b.over {
        return;
    }
    if a.over {
        *a = b;
        return;
    }
    merge(&mut a.vars, b.vars);
    merge(&mut a.holds, b.holds);
    a.locks.retain(|l| b.locks.contains(l));
    for t in b.tasks {
        if !a.tasks.iter().any(|x| Rc::ptr_eq(&x.does, &t.does)) {
            a.tasks.push(t);
        }
    }
    for h in b.handlers {
        if !a.handlers.contains(&h) {
            a.handlers.push(h);
        }
    }
    a.serves |= b.serves;
}

fn merge<K: Copy + Eq + std::hash::Hash>(a: &mut Rc<HashMap<K, Val>>, b: Rc<HashMap<K, Val>>) {
    if Rc::ptr_eq(a, &b) {
        return;
    }
    for (k, v) in b.iter() {
        if a.get(k) != Some(v) {
            Rc::make_mut(a).entry(*k).or_default().add(v);
        }
    }
}
