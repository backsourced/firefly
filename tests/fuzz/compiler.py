"""Gives the compiler damaged programs: compiler.py <firefly> <seed> <rounds>. It must answer with error messages,
never with a crash, a hang or endless memory."""
import concurrent.futures, glob, os, random, re, subprocess, sys, tempfile

firefly, seed, rounds = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
texts = [open(f, encoding="utf-8").read() for d in ["tests/programs", "tests/errors", "examples"] for f in sorted(glob.glob(d + "/*.ffx"))]
token = re.compile(r"\s+|\w+|\"|.", re.S)
words = [t for s in texts for t in token.findall(s) if not t.isspace()]
folder = tempfile.mkdtemp()


def damaged(r):
    ts = token.findall(r.choice(texts))
    if len(ts) > 1500:
        a = r.randrange(len(ts) - 1500)
        ts = ts[a:a + 1500]
    for _ in range(r.choice([1, 1, 2, 3, 8])):
        a = r.randrange(len(ts) + 1)
        b = min(len(ts), a + r.choice([1, 1, 2, 5, 30]))
        k = r.randrange(7)
        if k == 0: del ts[a:b]
        elif k == 1: ts[a:b] = [r.choice(words)]
        elif k == 2: ts[a:a] = [" " + r.choice(words) + " "]
        elif k == 3: ts[a:a] = ts[a:b] * r.choice([1, 2, 300])
        elif k == 4: del ts[a:]
        elif k == 5:
            c = r.randrange(len(ts) + 1)
            ts[a:a] = ts[c:c + 20]
        else: ts[a:b] = [r.choice(["\0", "é", "\U0001f600", "{", "}", "(", ")", "\"", "'", "\\", "#", "@", "$", "99999999999999999999", "0x", "1e999", "macro", "asm", "/*", "[", "<", ">"])]
        if not ts: ts = ["x"]
    return "".join(ts)


try:
    import resource
except ImportError:  # Windows
    resource = None


def limits():
    resource.setrlimit(resource.RLIMIT_AS, (4 << 30, 4 << 30))


def one(i):
    s = damaged(random.Random(seed * 1000003 + i))
    path = os.path.join(folder, f"p{i}.ffx")
    with open(path, "w", encoding="utf-8") as f: f.write(s)
    why = None
    for how in (["check"], ["fmt", "--check"]) if i % 4 == 0 else (["check"],):
        try:
            p = subprocess.run([firefly, *how, path], capture_output=True, timeout=30, preexec_fn=limits if resource and sys.platform == "linux" else None)
            out = (p.stdout + p.stderr).decode("utf-8", "replace")
            if p.returncode < 0 or p.returncode > 2 or "panicked" in out or "internal error" in out or "overflowed its stack" in out:
                why = f"{how[0]}: exit {p.returncode}: {out[-500:]}"
            elif p.returncode and not out.strip():
                why = f"{how[0]}: exit {p.returncode} without a message"
        except subprocess.TimeoutExpired:
            why = f"{how[0]}: no end within 30 s"
        if why: break
    if not why: os.remove(path)
    return path, why


found = 0
with concurrent.futures.ThreadPoolExecutor(os.cpu_count()) as pool:
    for path, why in pool.map(one, range(rounds)):
        if why:
            found += 1
            if found <= 10: print(f"{path}: {why}")
print(f"compiler: {rounds} programs, {found} problems")
sys.exit(found > 0)
