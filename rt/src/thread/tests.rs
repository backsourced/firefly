use super::*;
use crate::coll::{firefly_list_new, firefly_list_push, firefly_list_remove};
use crate::gc::{alloc, firefly_gc_collect, heap_bytes};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::SeqCst};

fn closure(f: extern "C" fn(i64), caps: &[i64]) -> i64 {
    let p = alloc((1 + caps.len()) * 8, true) as *mut i64;
    unsafe {
        *p = f as usize as i64;
        for (i, c) in caps.iter().enumerate() {
            *p.add(1 + i) = *c;
        }
    }
    p as i64
}

fn cap(c: i64, i: usize) -> i64 {
    unsafe { *(c as *const i64).add(1 + i) }
}

fn word(p: i64, i: usize) -> i64 {
    unsafe { *(p as *const i64).add(i) }
}

// ------------------------------------------------------------ basic spawn / join

static COUNTER: AtomicI64 = AtomicI64::new(0);
static IDS_OK: AtomicI64 = AtomicI64::new(0);

extern "C" fn counter_worker(c: i64) {
    let want_id = cap(c, 0);
    let m = cap(c, 1);
    if firefly_thread_current() == want_id {
        IDS_OK.fetch_add(1, SeqCst);
    }
    for i in 0..1000 {
        // read-modify-write protected by a Firefly mutex (threads run in parallel)
        firefly_mutex_lock(m);
        let v = COUNTER.load(SeqCst);
        COUNTER.store(v + 1, SeqCst);
        firefly_mutex_unlock(m);
        if i % 50 == 0 {
            firefly_thread_yield();
        }
    }
}

extern "C" fn spawn_join_entry() {
    assert_eq!(firefly_thread_current(), 0);
    let m = firefly_sync_new(1);
    let mut ids = Vec::new();
    for _ in 0..6 {
        // the thread id is only known after spawning: pass the expected id (next id)
        let expected = ids.len() as i64 + 1;
        let c = closure(counter_worker, &[expected, m]);
        let id = firefly_thread_spawn(c);
        assert_eq!(id, expected);
        ids.push(id);
    }
    for &id in &ids {
        firefly_thread_join(id);
    }
    firefly_thread_join(ids[0]); // joining twice: no-op
    firefly_thread_join(12345); // unknown: no-op
    assert_eq!(COUNTER.load(SeqCst), 6000);
    assert_eq!(IDS_OK.load(SeqCst), 6);
    std::hint::black_box(m);
}

#[test]
fn spawn_join_and_current() {
    crate::run_program(spawn_join_entry);
}

// ------------------------------------------------------------ producer / consumer

const PRODUCERS: i64 = 2;
const CONSUMERS: i64 = 3;
const PER_PRODUCER: i64 = 600;
const TOTAL: i64 = PRODUCERS * PER_PRODUCER;
const QCAP: i64 = 4;
static CONSUMED: AtomicI64 = AtomicI64::new(0);
static SUM: AtomicI64 = AtomicI64::new(0);
static BAD: AtomicI64 = AtomicI64::new(0);

// state object: [list, mutex, c_items, c_space]
extern "C" fn producer(c: i64) {
    let st = cap(c, 0);
    let (list, m, items, space) = (word(st, 0), word(st, 1), word(st, 2), word(st, 3));
    let base = cap(c, 1);
    for i in 0..PER_PRODUCER {
        let b = alloc(16, false) as *mut i64;
        unsafe {
            *b = base + i;
            *b.add(1) = 0x5EED;
        }
        firefly_mutex_lock(m);
        while word(list, 0) >= QCAP {
            firefly_condvar_wait(space, m);
        }
        firefly_list_push(list, b as i64);
        firefly_condvar_notify(items);
        firefly_mutex_unlock(m);
        if i % 50 == 0 {
            firefly_gc_collect();
        }
    }
}

extern "C" fn consumer(c: i64) {
    let st = cap(c, 0);
    let (list, m, items, space) = (word(st, 0), word(st, 1), word(st, 2), word(st, 3));
    loop {
        firefly_mutex_lock(m);
        while word(list, 0) == 0 {
            if CONSUMED.load(SeqCst) >= TOTAL {
                firefly_mutex_unlock(m);
                return;
            }
            firefly_condvar_wait(items, m);
        }
        let b = firefly_list_remove(list, 0, 0);
        let n = CONSUMED.fetch_add(1, SeqCst) + 1;
        firefly_condvar_notify(space);
        if n >= TOTAL {
            firefly_condvar_notify(items);
        }
        firefly_mutex_unlock(m);
        if word(b, 1) != 0x5EED {
            BAD.fetch_add(1, SeqCst);
        }
        SUM.fetch_add(word(b, 0), SeqCst);
        if n % 40 == 0 {
            firefly_gc_collect();
        }
    }
}

extern "C" fn prodcons_entry() {
    let list = firefly_list_new(1);
    let st = alloc(32, true) as *mut i64;
    unsafe {
        *st = list;
        *st.add(1) = firefly_sync_new(1);
        *st.add(2) = firefly_sync_new(2);
        *st.add(3) = firefly_sync_new(2);
    }
    let mut ids = Vec::new();
    for k in 0..CONSUMERS {
        let _ = k;
        ids.push(firefly_thread_spawn(closure(consumer, &[st as i64])));
    }
    for p in 0..PRODUCERS {
        ids.push(firefly_thread_spawn(closure(producer, &[st as i64, p * 1_000_000])));
    }
    for id in ids {
        firefly_thread_join(id);
    }
    std::hint::black_box(st);
}

#[test]
fn producer_consumer_with_cond() {
    crate::run_program(prodcons_entry);
    assert_eq!(CONSUMED.load(SeqCst), TOTAL);
    assert_eq!(BAD.load(SeqCst), 0);
    let expect: i64 = (0..PRODUCERS).map(|p| (0..PER_PRODUCER).map(|i| p * 1_000_000 + i).sum::<i64>()).sum();
    assert_eq!(SUM.load(SeqCst), expect);
}

// ------------------------------------------------------------ ping-pong: no lost wakeups

static TURN: AtomicI64 = AtomicI64::new(0);
const ROUNDS: i64 = 2000;

extern "C" fn pong(c: i64) {
    let (cv, m) = (cap(c, 0), cap(c, 1));
    for _ in 0..ROUNDS {
        firefly_mutex_lock(m);
        while TURN.load(SeqCst) != 1 {
            firefly_condvar_wait(cv, m);
        }
        TURN.store(0, SeqCst);
        firefly_condvar_notify(cv);
        firefly_mutex_unlock(m);
    }
}

extern "C" fn pingpong_entry() {
    let cv = firefly_sync_new(2);
    let m = firefly_sync_new(1);
    let id = firefly_thread_spawn(closure(pong, &[cv, m]));
    for _ in 0..ROUNDS {
        firefly_mutex_lock(m);
        TURN.store(1, SeqCst);
        firefly_condvar_notify(cv);
        while TURN.load(SeqCst) != 0 {
            firefly_condvar_wait(cv, m);
        }
        firefly_mutex_unlock(m);
    }
    firefly_thread_join(id);
    std::hint::black_box((cv, m));
}

#[test]
fn ping_pong_has_no_lost_wakeups() {
    crate::run_program(pingpong_entry);
}

// ------------------------------------------------------------ GC with objects only on thread stacks

const GC_THREADS: i64 = 8;
const OBJS: usize = 48;
static GC_FAILS: AtomicI64 = AtomicI64::new(0);
static GC_DONE: AtomicI64 = AtomicI64::new(0);

fn magic(t: i64, j: usize) -> i64 {
    0x1000_0000 + t * 1000 + j as i64
}

#[inline(never)]
extern "C" fn stack_holder(c: i64) {
    let t = cap(c, 0);
    // objects referenced from this thread's stack only
    let mut mine = [0i64; OBJS];
    for (j, m) in mine.iter_mut().enumerate() {
        let o = alloc(32, false) as *mut i64;
        unsafe {
            *o = magic(t, j);
            *o.add(1) = !magic(t, j);
        }
        *m = o as i64;
    }
    std::hint::black_box(&mut mine);
    for round in 0..120 {
        match round % 3 {
            0 => firefly_thread_yield(),
            1 => firefly_thread_sleep_ms(1),
            _ => {}
        }
        for _ in 0..32 {
            // garbage
            let g = alloc(8 << 10, false) as *mut i64;
            unsafe { *g = 1 };
        }
        firefly_gc_collect();
        if t % 2 == 0 && round % 10 == 0 {
            firefly_thread_yield();
        }
        for (j, &m) in mine.iter().enumerate() {
            if word(m, 0) != magic(t, j) || word(m, 1) != !magic(t, j) {
                GC_FAILS.fetch_add(1, SeqCst);
            }
        }
    }
    std::hint::black_box(&mine);
    GC_DONE.fetch_add(1, SeqCst);
}

extern "C" fn gc_stress_entry() {
    let mut ids = Vec::new();
    for t in 0..GC_THREADS {
        ids.push(firefly_thread_spawn(closure(stack_holder, &[t])));
    }
    // main also churns while others are parked
    let keep = alloc(64, false) as *mut i64;
    unsafe { *keep = 777 };
    for _ in 0..100 {
        for _ in 0..16 {
            alloc(16 << 10, false);
        }
        firefly_gc_collect();
        firefly_thread_yield();
    }
    assert_eq!(unsafe { *std::hint::black_box(keep) }, 777);
    for id in ids {
        firefly_thread_join(id);
    }
    assert!(heap_bytes() < 64 << 20, "heap kept growing: {}", heap_bytes());
}

#[test]
fn gc_keeps_objects_held_only_on_other_threads_stacks() {
    crate::run_program(gc_stress_entry);
    assert_eq!(GC_FAILS.load(SeqCst), 0);
    assert_eq!(GC_DONE.load(SeqCst), GC_THREADS);
}

// ------------------------------------------------------------ unstarted thread closures are roots

static PAYLOAD_OK: AtomicBool = AtomicBool::new(false);

extern "C" fn payload_thread(c: i64) {
    firefly_thread_sleep_ms(20); // let the spawner collect first
    let p = cap(c, 0);
    PAYLOAD_OK.store(word(p, 0) == 4242 && word(p, 1) == 99, SeqCst);
}

#[inline(never)]
fn spawn_with_payload() -> (i64, i64) {
    let p = alloc(16, false) as *mut i64;
    unsafe {
        *p = 4242;
        *p.add(1) = 99;
    }
    let c = closure(payload_thread, &[p as i64]);
    (firefly_thread_spawn(c), c)
}

extern "C" fn unstarted_entry() {
    let (id, c) = spawn_with_payload();
    // The closure is only referenced by the thread registry (and maybe the new thread).
    std::hint::black_box(c);
    for _ in 0..5 {
        alloc(1 << 20, false);
        firefly_gc_collect();
    }
    firefly_thread_join(id);
}

#[test]
fn closure_of_unstarted_thread_is_a_root() {
    crate::run_program(unstarted_entry);
    assert!(PAYLOAD_OK.load(SeqCst));
}

// ------------------------------------------------------------ sleep, yield, misc runtime functions

static STARTED: AtomicI64 = AtomicI64::new(0);
static LOG: Mutex<Vec<i64>> = Mutex::new(Vec::new());

extern "C" fn yielder(c: i64) {
    let t = cap(c, 0);
    STARTED.fetch_add(1, SeqCst);
    while STARTED.load(SeqCst) < 2 {
        firefly_thread_yield(); // wait (politely) until the other thread exists
    }
    for _ in 0..200 {
        LOG.lock().unwrap().push(t);
        firefly_thread_yield();
    }
}

extern "C" fn sleep_misc_entry() {
    let t0 = crate::sys::firefly_now_ms();
    firefly_thread_sleep_ms(30);
    let dt = crate::sys::firefly_now_ms() - t0;
    assert!(dt >= 29, "slept only {dt} ms");
    firefly_thread_sleep_ms(-5); // negative = no sleep, not a hang
    assert!(crate::sys::firefly_unix_time_ms() > 1_600_000_000_000);
    assert!(crate::sys::firefly_cpu_count() >= 1);

    let name = crate::text::mk_string("FIREFLY_RT_SURELY_UNSET_VARIABLE");
    assert_eq!(crate::sys::firefly_env_var(name), 0);
    std::env::set_var("FIREFLY_RT_TEST_VAR", "hello");
    let v = crate::sys::firefly_env_var(crate::text::mk_string("FIREFLY_RT_TEST_VAR"));
    assert_eq!(&*crate::text::text(v), "hello");

    crate::sys::set_args(vec!["a".into(), "bb".into()]);
    assert_eq!(crate::sys::firefly_args_count(), 2);
    assert_eq!(&*crate::text::text(crate::sys::firefly_arg(1)), "bb");
    assert_eq!(crate::sys::firefly_arg(2), 0);
    assert_eq!(crate::sys::firefly_arg(-1), 0);
    crate::sys::set_args(Vec::new());

    // two threads that yield often both make progress
    LOG.lock().unwrap().clear();
    let a = firefly_thread_spawn(closure(yielder, &[1]));
    let b = firefly_thread_spawn(closure(yielder, &[2]));
    firefly_thread_join(a);
    firefly_thread_join(b);
    let log = LOG.lock().unwrap().clone();
    assert_eq!(log.len(), 400);
    // threads run in parallel: no particular interleaving is guaranteed
    assert_eq!(log.iter().filter(|&&t| t == 1).count(), 200);
}

#[test]
fn sleep_yield_and_misc_functions() {
    crate::run_program(sleep_misc_entry);
}

// ------------------------------------------------------------ program end abandons threads

static AFTER_END: AtomicI64 = AtomicI64::new(0);

extern "C" fn late_thread(_c: i64) {
    firefly_thread_sleep_ms(1500);
    AFTER_END.fetch_add(1, SeqCst); // must never run: main already returned
}

extern "C" fn waiter_thread(c: i64) {
    let m = cap(c, 1);
    firefly_mutex_lock(m);
    firefly_condvar_wait(cap(c, 0), m); // never notified
    AFTER_END.fetch_add(1, SeqCst);
}

extern "C" fn spinner_thread(_c: i64) {
    // pure computation: stopped at a safepoint when the program ends
    loop {
        firefly_safepoint();
        let p = alloc(64, false);
        std::hint::black_box(p);
        if AFTER_END.load(SeqCst) > 1000 {
            break;
        }
    }
    AFTER_END.fetch_add(1, SeqCst);
}

static LEAVING: Mutex<Option<std::time::Instant>> = Mutex::new(None);

extern "C" fn leaving_entry() {
    // from here: before this, run_program may wait for another test's program to end
    *LEAVING.lock().unwrap() = Some(std::time::Instant::now());
    let cv = firefly_sync_new(2);
    let m = firefly_sync_new(1);
    firefly_thread_spawn(closure(late_thread, &[]));
    firefly_thread_spawn(closure(waiter_thread, &[cv, m]));
    firefly_thread_spawn(closure(spinner_thread, &[]));
    firefly_thread_sleep_ms(5);
}

extern "C" fn second_program() {
    let id = firefly_thread_spawn(closure(late_thread2, &[]));
    firefly_thread_join(id);
}

extern "C" fn late_thread2(_c: i64) {
    SECOND_RAN.store(true, SeqCst);
}
static SECOND_RAN: AtomicBool = AtomicBool::new(false);

#[test]
fn process_ends_when_main_returns() {
    crate::run_program(leaving_entry);
    let ms = LEAVING.lock().unwrap().unwrap().elapsed().as_millis();
    assert!(ms < 1300, "run_program waited for other threads ({ms} ms)");
    crate::run_program(second_program);
    assert!(SECOND_RAN.load(SeqCst));
    std::thread::sleep(std::time::Duration::from_millis(1700));
    assert_eq!(AFTER_END.load(SeqCst), 0, "a thread ran after the program ended");
}

// ------------------------------------------------------------ fatal paths (subprocess)

extern "C" fn blocker(c: i64) {
    let m = firefly_sync_new(1);
    firefly_mutex_lock(m);
    firefly_condvar_wait(cap(c, 0), m);
}

fn wait_forever(cv: i64) {
    let m = firefly_sync_new(1);
    firefly_mutex_lock(m);
    firefly_condvar_wait(cv, m);
}
extern "C" fn short_lived(_c: i64) {
    firefly_thread_sleep_ms(50);
}
extern "C" fn exploder(_c: i64) {
    crate::sys::rt_error(0, "boom in thread");
}
extern "C" fn div_thread(_c: i64) {
    crate::sys::firefly_panic_div(0);
}

extern "C" fn s_deadlock_main() {
    let cv = firefly_sync_new(2);
    wait_forever(cv);
}
extern "C" fn s_deadlock_join() {
    let cv = firefly_sync_new(2);
    let id = firefly_thread_spawn(closure(blocker, &[cv]));
    firefly_thread_join(id);
}
extern "C" fn s_deadlock_on_exit() {
    let cv = firefly_sync_new(2);
    firefly_thread_spawn(closure(short_lived, &[]));
    wait_forever(cv); // the only other thread ends without notifying
}
extern "C" fn s_self_join_cycle() {
    // two threads join/wait on each other's progress forever
    let cv = firefly_sync_new(2);
    firefly_thread_spawn(closure(blocker, &[cv]));
    firefly_thread_spawn(closure(blocker, &[cv]));
    firefly_thread_sleep_ms(20);
    wait_forever(cv);
}
extern "C" fn lock_holder(c: i64) {
    firefly_mutex_lock(cap(c, 0));
    firefly_thread_sleep_ms(10);
    // ends while holding the mutex
}
extern "C" fn s_deadlock_mutex() {
    let m = firefly_sync_new(1);
    let id = firefly_thread_spawn(closure(lock_holder, &[m]));
    firefly_thread_join(id);
    firefly_mutex_lock(m);
}
extern "C" fn s_thread_error() {
    let id = firefly_thread_spawn(closure(exploder, &[]));
    firefly_thread_join(id);
    println!("not reached");
}
extern "C" fn s_thread_div() {
    firefly_thread_spawn(closure(div_thread, &[]));
    wait_forever(firefly_sync_new(2));
}

#[test]
fn child_scenarios() {
    // Only does something when re-executed by `fatal_paths_exit_with_runtime_errors`.
    let Ok(name) = std::env::var("FIREFLY_RT_CHILD") else { return };
    let e: extern "C" fn() = match name.as_str() {
        "deadlock_main" => s_deadlock_main,
        "deadlock_join" => s_deadlock_join,
        "deadlock_on_exit" => s_deadlock_on_exit,
        "deadlock_many" => s_self_join_cycle,
        "deadlock_mutex" => s_deadlock_mutex,
        "thread_error" => s_thread_error,
        "thread_div" => s_thread_div,
        _ => panic!("unknown scenario"),
    };
    crate::run_program(e);
    std::process::exit(42); // the scenario must not return normally
}

#[test]
fn fatal_paths_exit_with_runtime_errors() {
    let exe = std::env::current_exe().unwrap();
    let cases = [
        ("deadlock_main", "runtime error: deadlock: all threads are blocked"),
        ("deadlock_join", "runtime error: deadlock: all threads are blocked"),
        ("deadlock_on_exit", "runtime error: deadlock: all threads are blocked"),
        ("deadlock_many", "runtime error: deadlock: all threads are blocked"),
        ("deadlock_mutex", "runtime error: deadlock: all threads are blocked"),
        ("thread_error", "runtime error: boom in thread"),
        ("thread_div", "runtime error: integer division by zero"),
    ];
    for (name, msg) in cases {
        let out = std::process::Command::new(&exe)
            .args(["thread::tests::child_scenarios", "--exact", "--nocapture", "--test-threads=1"])
            .env("FIREFLY_RT_CHILD", name)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{name}: wrong exit code; stderr: {err}");
        assert!(err.contains(msg), "{name}: stderr was {err}");
        assert!(!String::from_utf8_lossy(&out.stdout).contains("not reached"), "{name}");
    }
}

#[test]
fn table_registers_thread_functions() {
    let t = crate::table();
    for n in [
        "firefly_thread_spawn", "firefly_thread_join", "firefly_thread_yield", "firefly_thread_sleep_ms",
        "firefly_thread_current", "firefly_cond_new", "firefly_cond_wait", "firefly_cond_notify_all",
        "firefly_cpu_count", "firefly_now_ms", "firefly_unix_time_ms", "firefly_env_var",
        "firefly_args_count", "firefly_arg", "firefly_safepoint", "firefly_mutex_lock", "firefly_condvar_wait",
        "firefly_atomic_cas", "firefly_sync_new", "firefly_thread_done",
    ] {
        assert!(t.iter().any(|f| f.name == n), "{n} missing from the table");
    }
    let mut names: Vec<_> = t.iter().map(|f| f.name).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), t.len(), "duplicate names in table");
}

// ------------------------------------------------------------ atomics and parallel allocation

static ATOMIC_CELL: AtomicI64 = AtomicI64::new(0);

extern "C" fn atomic_worker(c: i64) {
    let a = cap(c, 0);
    let keep = alloc(48, true) as *mut i64;
    unsafe { *keep = 31337 };
    for i in 0..20_000 {
        firefly_atomic_add(a, 1);
        // CAS loop doubling as a second counter
        loop {
            let v = firefly_atomic_load(a);
            let _ = v;
            let old = ATOMIC_CELL.load(SeqCst);
            if firefly_atomic_cas(a, v, v) == 1 {
                ATOMIC_CELL.store(old, SeqCst);
                break;
            }
        }
        if i % 64 == 0 {
            let p = alloc(256, false) as *mut i64; // concurrent allocation (and collections)
            unsafe { *p = i };
        }
        firefly_safepoint();
    }
    assert_eq!(unsafe { *std::hint::black_box(keep) }, 31337);
}

extern "C" fn atomic_entry() {
    let a = firefly_sync_new(1);
    let ids: Vec<i64> = (0..4).map(|_| firefly_thread_spawn(closure(atomic_worker, &[a]))).collect();
    for id in ids {
        firefly_thread_join(id);
    }
    assert_eq!(firefly_atomic_load(a), 80_000);
    assert_eq!(firefly_atomic_swap(a, 5), 80_000);
    assert_eq!(firefly_atomic_cas(a, 4, 9), 0);
    assert_eq!(firefly_atomic_cas(a, 5, 9), 1);
    assert_eq!(firefly_atomic_load(a), 9);
    assert_eq!(firefly_mutex_try_lock(firefly_sync_new(1)), 1);
}

#[test]
fn atomics_under_contention_with_parallel_allocation() {
    crate::run_program(atomic_entry);
}
