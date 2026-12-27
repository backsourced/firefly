#!/usr/bin/env python3
"""Time and memory for a program as large as a compiler: how long Firefly may take to check and to start it, and
how fast the steps of the compiler written in Firefly are next to those in Rust. The limits leave a slow machine
about five times as long as a fast one needs, so what goes over them has a reason other than the machine.

Usage: tests/limits.py     (after `cargo build --release`; some seconds)
"""
import os
import re
import subprocess
import sys
import tempfile
import time

os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
exe = ".exe" if os.name == "nt" else ""
firefly = os.path.abspath("target/release/firefly" + exe)
bad = 0


def limit(what, value, most, unit):
    global bad
    ok = value <= most
    bad += not ok
    print(f"{'ok  ' if ok else 'FAIL'} {what}: {value:.2f} {unit} (at most {most} {unit})", flush=True)


def run(*args):
    """Seconds, highest memory in MB (0 where the system doesn't tell) and output."""
    start = time.time()
    with tempfile.TemporaryFile() as out:
        p = subprocess.Popen(args, stdout=out, stderr=subprocess.STDOUT)
        used = 0
        if hasattr(os, "wait4"):
            _, status, r = os.wait4(p.pid, 0)
            p.returncode = os.waitstatus_to_exitcode(status)
            used = r.ru_maxrss / (1 << 20 if sys.platform == "darwin" else 1 << 10)
        else:
            p.wait()
        took = time.time() - start
        out.seek(0)
        text = out.read().decode(errors="replace").replace("\r\n", "\n")
    if p.returncode:
        sys.exit(f"FAIL {' '.join(args)} ended with {p.returncode}:\n{text[:2000]}")
    return took, used, text


# One file of the large program, about 100 lines: what a compiler is made of.
PART = """import "part{before}"
type Id{n} = int
enum Node{n} {{
    Num(int line, int value), Text(int line, string text), Pair(int line, Node{n} left, Node{n} right), Many(int line, List<Node{n}> parts)
}}
class Walk{n} {{
    private Map<string, int> names = {{}}
    private List<string> messages = []
    int depth
    Walk{n}(int depth) {{ this.depth = depth }}
    int value(Node{n} x) {{
        return match x {{
            Num(_, v) => v,
            Text(line: l, text: t) => {{
                if !names.has(t) {{ names[t] = names.len() + l }}
                names[t]
            }}
            Pair(_, a, b) => value(a) + value(b),
            Many(parts: ps) => {{
                int all = 0
                for p in ps {{ all += value(p) }}
                all
            }}
        }}
    }}
    string show(Node{n} x) {{
        return match x {{
            Num(_, v) => "{{v}}",
            Text(_, t) => repr(t),
            Pair(_, a, b) => "({{show(a)}} {{show(b)}})",
            Many(_, ps) => ps.map(p -> show(p)).join(", ")
        }}
    }}
    void note(string text) {{ messages.push("{{messages.len() + 1}}: {{text}}") }}
    List<string> notes() {{ return messages }}
}}
data class Place{n} {{
    string file, int line, int column
    string text() {{ return "{{file}}:{{line}}:{{column}}" }}
    bool before(Place{n} other) {{ return line < other.line || line == other.line && column < other.column }}
}}
Node{n} tree{n}(int depth) {{
    if depth == 0 {{ return Node{n}.Num(1, {n}) }}
    if depth % 3 == 0 {{ return Node{n}.Many(depth, [tree{n}(depth - 1), Node{n}.Text(depth, "name{n}")]) }}
    return Node{n}.Pair(depth, tree{n}(depth - 1), tree{n}(0))
}}
""" + "".join("""int step{n}_%d(int a, List<int> xs) {{
    int out = a
    for i in 0..xs.len() {{
        if xs[i] %% %d == 0 {{ out += xs[i] * %d }} else {{ out -= i }}
        while out > 1000 {{ out = out / 2 }}
    }}
    return out
}}
""" % (k, k + 2, k + 3) for k in range(6)) + """int all{n}() {{
    Walk{n} w = Walk{n}({n})
    Node{n} t = tree{n}(9)
    w.note(w.show(t))
    Place{n} a = Place{n}("part{n}", 1, 2)
    List<int> xs = [1, 2, 3, w.notes().len()]
    Id{n} sum = w.value(t) + (if a.before(Place{n}(a.text(), 2, 1)) {{ 1 }} else {{ 0 }})
    return (sum + step{n}_0(1, xs) + step{n}_1(2, xs) + step{n}_2(3, xs) + step{n}_3(4, xs) + step{n}_4(5, xs) + step{n}_5(6, xs) + all{before}()) % 100000
}}
"""

with tempfile.TemporaryDirectory() as tmp:
    parts = 300
    lines = 0
    for n in range(1, parts + 1):
        text = PART.format(n=n, before=n - 1)
        lines += text.count("\n")
        with open(os.path.join(tmp, f"part{n}.ffx"), "w") as f:
            f.write(text)
    with open(os.path.join(tmp, "part0.ffx"), "w") as f:
        f.write("int all0() { return 0 }\n")
    main = os.path.join(tmp, "main.ffx")
    with open(main, "w") as f:
        f.write(f'import "part{parts}"\nprint(all{parts}())\n')
    print(f"a program of {lines} lines in {parts} files:")
    took, used, _ = run(firefly, "check", main)
    limit("firefly check", took, 5, "s")
    limit("firefly check, memory", used, 600, "MB")
    took, used, first = run(firefly, "run", main)
    limit("firefly run, until it ends", took, 30, "s")
    limit("firefly run, memory", used, 700, "MB")
    ir = os.path.join(tmp, "main.ffir")
    took, _, _ = run(firefly, "emit-ir", main, "-o", ir)
    limit("the written-down form", took, 10, "s")
    limit("its size", os.path.getsize(ir) / (1 << 20), 100, "MB")

    print("the steps written in Firefly:")
    built = os.path.join(tmp, "selfhost")
    run(firefly, "build", "selfhost/main.ffx", "-o", built)
    numbers = lambda text: [float(x) for x in re.findall(r"([\d.]+) ms", text)]
    rust = numbers(run(firefly, "time-syntax", "40", "selfhost/parser.ffx")[2])
    _, _, text = run(built + exe, "time", "40", "selfhost/parser.ffx")
    ours = numbers(text)
    limit("reading the words, next to Rust", ours[0] / rust[0], 2.5, "times")
    limit("the syntax tree, next to Rust", ours[1] / rust[1], 2, "times")
    _, used, _ = run(built + exe, "time", "300", "selfhost/parser.ffx")
    limit("memory after 300 rounds (all of them together need 1500 MB)", used, 250, "MB")
    took, _, text = run(built + exe, "ir", ir)
    limit("reading and writing the form of the large program", took, 20, "s")

print("limits:", "FAILURES" if bad else "all kept")
sys.exit(bool(bad))
