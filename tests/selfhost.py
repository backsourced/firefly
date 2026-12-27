#!/usr/bin/env python3
"""The first two steps of the compiler exist in Rust (src/lexer.rs, macros.rs, parser.rs) and in Firefly
(selfhost/). Both have to make the same of every .ffx file here: the same tokens, the same syntax tree, or the same
mistakes in the same places. So that the messages are compared too, the files are also damaged in all sorts of ways.

Usage: tests/selfhost.py [ROUNDS [SEED]]     (after `cargo build --release`; ROUNDS damaged files, 2000 if not given)
"""
import os
import random
import re
import subprocess
import sys
import tempfile

rounds = int(sys.argv[1]) if len(sys.argv) > 1 else 2000
random.seed(int(sys.argv[2]) if len(sys.argv) > 2 else 1)
os.chdir(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
exe = ".exe" if os.name == "nt" else ""
firefly = os.path.abspath(os.environ.get("FIREFLY", "target/release/firefly" + exe))

PIECES = re.compile(r'\s+|\w+|"(?:\\.|[^"\\\n])*"|[^\w\s]')
STRAY = """{ } ( ) [ ] < > , ; : . ? ?? -> => = == " ' \\ $ é “ # throws async yield defer using select match if while let
try catch finally for in int float void fn macro import struct class enum private extern link data value test bench
measure unit 1 2.5 0x 1e r" /* @ @json(camel) unsafe .. ..= is as ++ :: await - ! static abstract switch do else return
throw super this new""".split() + ["type T =", "type T<A>=", "if let", "while let", "throw x", "\n"]


def damaged(text):
    parts = PIECES.findall(text)
    if len(parts) > 1500:
        start = random.randrange(len(parts) - 1500)
        parts = parts[start:start + 1500]
    for _ in range(random.choice([1, 1, 2, 3, 6])):
        if not parts:
            break
        i, how = random.randrange(len(parts)), random.random()
        if how < 0.3:
            del parts[i]
        elif how < 0.45:
            parts.insert(i, random.choice(parts))
        elif how < 0.6:
            j = random.randrange(len(parts))
            parts[i], parts[j] = parts[j], parts[i]
        elif how < 0.9:
            parts.insert(i, f" {random.choice(STRAY)} ")
        else:
            parts[i] = random.choice(STRAY)
    return "".join(parts)


def by_file(output):
    out, name = {}, None
    for line in output.decode("utf-8", "replace").split("\n"):
        if line.startswith("== "):
            name = line[3:]
            out[name] = []
        elif name:
            out[name].append(line)
    return out


def run(command):
    r = subprocess.run(command, capture_output=True)
    if r.returncode:
        sys.exit(f"selfhost: FAILED, {command[:2]} ended with {r.returncode}:\n{r.stderr.decode('utf-8', 'replace')[-2000:]}")
    return by_file(r.stdout)


def compare(files, here):
    different = 0
    for step in ("tokens", "syntax"):
        for i in range(0, len(files), 200):
            part = files[i:i + 200]
            rust, own = run([firefly, "emit-" + step] + part), run([here, step] + part)
            for f in part:
                if rust.get(f) == own.get(f) and f in rust:
                    continue
                different += 1
                if different <= 5:
                    a, b = "\n".join(rust.get(f, [])), "\n".join(own.get(f, []))
                    at = next((k for k, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
                    print(f"{step} of {f} differ:\n  Rust:    {a[max(0, at - 80):at + 120]!r}\n  Firefly: {b[max(0, at - 80):at + 120]!r}")
                    if "damaged" in f:
                        print(open(f, encoding="utf-8").read()[:1500])
    return different


with tempfile.TemporaryDirectory() as work:
    here = os.path.join(work, "steps" + exe)
    built = subprocess.run([firefly, "build", "selfhost/main.ffx", "-o", here], capture_output=True)
    if built.returncode:
        sys.exit("selfhost: FAILED to build\n" + (built.stdout + built.stderr).decode("utf-8", "replace"))
    files = subprocess.run(["git", "ls-files", "*.ffx"], capture_output=True, text=True).stdout.split("\n")
    files = [f for f in files if f and os.path.exists(f)]
    if len(files) < 400:
        sys.exit("selfhost: FAILED, the .ffx files of the repository are missing")
    texts = [open(f, encoding="utf-8", errors="replace").read() for f in files]
    broken = []
    for k in range(rounds):
        broken.append(os.path.join(work, f"damaged{k}.ffx"))
        with open(broken[-1], "w", encoding="utf-8", newline="\n") as f:
            f.write(damaged(random.choice(texts)))
    bad = compare(files, here) + compare(broken, here)
    if bad:
        sys.exit(f"selfhost: FAILED, {bad} differ")
    print(f"selfhost: {len(files)} files and {rounds} damaged ones, all the same")
