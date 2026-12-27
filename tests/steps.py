#!/usr/bin/env python3
"""The steps of the compiler, one by one, on every program of the repository.

    python3 tests/steps.py [PART OF A NAME]

* Each step gives the same result every time: tree, checked program, final form.
* The written-down form (docs/ir.md) loses nothing: read and written again it is the same, it gives the same
  C, and running it gives the output that is expected of the program.
* The reader and the writer of it in Firefly (selfhost/ir.ffx) understand it in the same way.
"""
import glob, os, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor

root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
os.chdir(root)
exe = ".exe" if os.name == "nt" else ""
FF = os.environ.get("FIREFLY", os.path.join(root, "target", "release", "firefly" + exe))
only = sys.argv[1] if len(sys.argv) > 1 else ""


def ff(*args, stdin=None):
    r = subprocess.run([FF, *args], capture_output=True, stdin=stdin or subprocess.DEVNULL, timeout=120)
    return r.returncode, r.stdout.replace(b"\r\n", b"\n"), r.stderr


def look(f, tmp):
    """What is wrong with this program, or None; and whether it compiles at all."""
    code, ir, err = ff("emit-ir", f)
    if code:
        return None, False
    for step in ("emit-linked", "emit-checked", "emit-ir"):
        a, b = ff(step, f), ff(step, f)
        if a[0] or a[1] != b[1]:
            return f"{step} differs from one time to the next", True
    kept = os.path.join(tmp, f.replace("/", "-").replace("\\", "-")[:-4] + ".ffir")
    with open(kept, "wb") as h:
        h.write(ir)
    code, again, err = ff("emit-ir", kept)
    if code or again != ir:
        return f"reading and writing it again changes it: {err.decode(errors='replace')[:200]}", True
    r = subprocess.run([os.path.join(tmp, "selfhost" + exe), "ir", kept], capture_output=True, timeout=120)
    code, again, err = r.returncode, r.stdout.replace(b"\r\n", b"\n"), r.stderr
    if code or again != ir:
        return f"selfhost/ir.ffx makes something else of it: {err.decode(errors='replace')[:200]}", True
    if ff("emit-c", f)[:2] != ff("emit-c", kept)[:2]:
        return "it gives other C", True
    want = f[:-4] + ".expected"
    if os.path.exists(want):
        code, out, err = ff("run", kept)
        with open(want, "rb") as h:
            if out.replace(b"\r\n", b"\n").rstrip() != h.read().replace(b"\r\n", b"\n").rstrip():
                return f"running it gives another output (exit {code}): {err.decode(errors='replace')[:300]}", True
    return None, True


def main():
    files = sorted(glob.glob("tests/programs/*.ffx") + glob.glob("examples/**/*.ffx", recursive=True) + glob.glob("bench/*.ffx") + ["selfhost/main.ffx"])
    files = [f for f in files if only in f]
    bad = compiled = 0
    with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor(os.cpu_count()) as pool:
        ff("build", "selfhost/main.ffx", "-o", os.path.join(tmp, "selfhost"))
        for f, (wrong, ok) in zip(files, pool.map(lambda f: look(f, tmp), files)):
            compiled += ok
            if wrong:
                bad += 1
                print(f"FAIL {f}: {wrong}")
    if not only and compiled < 150:
        print(f"FAIL only {compiled} programs compiled")
        bad += 1
    print(f"steps: {compiled} programs, {bad} problems")
    return 1 if bad else 0


sys.exit(main())
