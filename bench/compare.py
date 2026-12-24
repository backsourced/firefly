#!/usr/bin/env python3
"""The 14 speed programs in Firefly and in Rust (`rustc -C opt-level=3`), as a table.

    cargo build --release && python3 bench/compare.py [name...]
    python3 bench/compare.py --old path/to/older/firefly --old-programs folder [name...]

Every program has to print the same in all languages. The runs take turns, so that a busy moment of
the machine doesn't hit one side only; the fastest of them counts."""
import argparse, os, pathlib, platform, subprocess, sys, tempfile, time
from concurrent.futures import ThreadPoolExecutor

HERE = pathlib.Path(__file__).resolve().parent
ALL = "closures fib intmap json mandel matmul nbody objects shapes sieve sorts text trees words".split()

p = argparse.ArgumentParser()
p.add_argument("names", nargs="*", default=ALL)
p.add_argument("--runs", type=int, default=10)
p.add_argument("--old")
p.add_argument("--old-programs", type=pathlib.Path, default=HERE)
a = p.parse_args()
firefly = os.environ.get("FIREFLY", str(HERE.parent / "target/release/firefly"))
exe = ".exe" if os.name == "nt" else ""
tmp = tempfile.TemporaryDirectory()
out = pathlib.Path(tmp.name)


def build(job):
    name, kind = job
    to = out / f"{name}-{kind}{exe}"
    if kind == "rust":
        if (HERE / f"{name}-rs").is_dir():  # needs crates
            env = dict(os.environ, CARGO_TARGET_DIR=str(out / "cargo"))
            r = subprocess.run(["cargo", "build", "--release"], cwd=HERE / f"{name}-rs", env=env, capture_output=True, text=True)
            made = out / "cargo/release" / f"{name}{exe}"
            if made.exists():
                made.rename(to)
        else:
            r = subprocess.run(["rustc", "-C", "opt-level=3", "-o", to, HERE / f"{name}.rs"], capture_output=True, text=True)
    else:
        prog, src = (firefly, HERE) if kind == "firefly" else (a.old, a.old_programs)
        r = subprocess.run([prog, "build", src / f"{name}.ffx", "-o", to], capture_output=True, text=True)
    return job, to if to.exists() else None, r.stderr


kinds = ["rust", "firefly"] + (["old"] if a.old else [])
built = {}
with ThreadPoolExecutor(max(1, (os.cpu_count() or 2) // 2)) as pool:
    for job, path, err in pool.map(build, [(n, k) for n in a.names for k in kinds]):
        built[job] = path
        if not path:
            print(f"{job[0]} ({job[1]}) does not build: {err[-300:]}", file=sys.stderr)

print(f"{platform.system()} {platform.machine()}, {os.cpu_count()} processors, best of {a.runs}; milliseconds\n")
print("| program | Rust | Firefly | ratio |" + (" older Firefly | faster by |" if a.old else ""))
print("|---|---:|---:|---:|" + ("---:|---:|" if a.old else ""))
bad = False
for n in a.names:
    best = {}
    said = {}
    for _ in range(a.runs):
        for k in kinds:
            if not built[(n, k)]:
                continue
            t = time.perf_counter()
            try:
                r = subprocess.run([built[(n, k)]], capture_output=True, timeout=30)
            except subprocess.TimeoutExpired:
                print(f"{n} ({k}) takes more than 30 s", file=sys.stderr)
                built[(n, k)] = None
                continue
            t = (time.perf_counter() - t) * 1000
            best[k] = min(best.get(k, t), t)
            said[k] = r.stdout.replace(b"\r\n", b"\n") if r.returncode == 0 else r.stderr
    if len(set(said.values())) > 1:
        bad = True
        print(f"{n}: the programs print different things", file=sys.stderr)
    cell = lambda k: f"{best[k]:.0f}" if k in best else "-"
    ratio = lambda x, y: f"{best[x] / best[y]:.2f}×" if x in best and y in best else "-"
    print(f"| {n} | {cell('rust')} | {cell('firefly')} | {ratio('firefly', 'rust')} |" + (f" {cell('old')} | {ratio('old', 'firefly')} |" if a.old else ""), flush=True)
sys.exit(bad)
