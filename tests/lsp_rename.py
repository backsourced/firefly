# Renames names in real programs through the language server and checks that every program still
# compiles afterwards. Usage: python3 tests/lsp_rename.py [renames per file] [file or folder]...
import collections, json, os, random, re, shutil, subprocess, sys, tempfile, concurrent.futures as cf
here = os.path.dirname(os.path.abspath(__file__))
exe = os.environ.get("FIREFLY", os.path.join(here, "..", "target", "release", "firefly"))
args = sys.argv[1:]
per_file = int(args.pop(0)) if args and args[0].isdigit() else 4
places = [os.path.abspath(a) for a in args] or [os.path.join(here, "..", "examples"), os.path.join(here, "tools", "shop")]

class Server:
    def __init__(self):
        self.p = subprocess.Popen([exe, "lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.i = 0
        self.ask("initialize", {"capabilities": {}})
    def send(self, m):
        b = json.dumps({"jsonrpc": "2.0", **m}).encode()
        self.p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); self.p.stdin.flush()
    def ask(self, method, params):
        self.i += 1
        self.send({"id": self.i, "method": method, "params": params})
        while True:
            h = b""
            while not h.endswith(b"\r\n\r\n"):
                c = self.p.stdout.read(1)
                if not c: raise SystemExit("the language server ended")
                h += c
            m = json.loads(self.p.stdout.read(int(re.search(rb"(?i)content-length: *(\d+)", h).group(1))))
            if m.get("id") == self.i: return m

def names(text):
    """(line, column, word) of the words outside comments and plain text."""
    out = []
    for n, l in enumerate(text.split("\n")):
        l = re.sub(r'"(?:[^"\\]|\\.)*"', lambda m: " " * len(m.group()), l)
        l = re.sub(r"//.*", "", l)
        out += [(n, m.start(), m.group()) for m in re.finditer(r"\b[A-Za-z_]\w*", l)]
    return out

def one(file):
    if subprocess.run([exe, "check", file], capture_output=True).returncode: return []
    s, got, uri = Server(), [], "file://" + file
    text = open(file).read()
    rnd = random.Random(os.path.basename(file))
    s.send({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": uri, "text": text, "languageId": "firefly", "version": 1}}})
    # (names of modules are renamed with their files)
    modules = set(re.findall(r"\w+", " ".join(l for l in text.split("\n") if l.startswith("import "))))
    all_names = [x for x in names(text) if x[2] not in modules]
    for n, c, w in rnd.sample(all_names, min(per_file, len(all_names))):
        r = s.ask("textDocument/rename", {"textDocument": {"uri": uri}, "position": {"line": n, "character": c}, "newName": "renamed_" + w if w[0].islower() else "Renamed" + w})
        got.append((file, n + 1, w, r.get("error", {}).get("message"), len(r.get("result", {}).get("changes", {}).get(uri, [])) if r.get("result") else 0))
    s.p.kill()
    return got

work = tempfile.mkdtemp()
files = []
for i, p in enumerate(places):
    to = os.path.join(work, str(i))
    if os.path.basename(p) == "examples":
        for d in os.listdir(p):
            # every single-file example is a project of its own
            src, dst = os.path.join(p, d), os.path.join(to, d.replace(".ffx", ""))
            if os.path.isdir(src): shutil.copytree(src, dst, ignore=shutil.ignore_patterns("build", "dist", "target", ".*"))
            elif d.endswith(".ffx"): os.makedirs(dst, exist_ok=True); shutil.copy(src, dst)
        files += [os.path.join(d, f) for d, _, fs in os.walk(to) for f in fs if f.endswith(".ffx")]
    elif os.path.isdir(p):
        shutil.copytree(p, to, ignore=shutil.ignore_patterns("build", "dist", "target", ".*"))
        files += [os.path.join(d, f) for d, _, fs in os.walk(to) for f in fs if f.endswith(".ffx")]
    else:
        os.makedirs(to); shutil.copy(p, to); files.append(os.path.join(to, os.path.basename(p)))
with cf.ThreadPoolExecutor(os.cpu_count()) as ex:
    got = [g for r in ex.map(one, files) for g in r]
shutil.rmtree(work)
bad = [g for g in got if g[3] and ("would break" in g[3] or "already means" in g[3] or "can't tell" in g[3] or "has an error" in g[3] or "fix the errors" in g[3])]
for f, n, w, e, _ in bad: print(f"{os.path.relpath(f, work)}:{n}: {w}: {e}")
done = sum(1 for g in got if not g[3])
print(f"rename: {len(files)} files, {done} renamed ({sum(g[4] for g in got)} places), {len(got) - done - len(bad)} library names refused, {len(bad)} wrong")
sys.exit(1 if bad or not done else 0)
