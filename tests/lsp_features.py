# Language-server features end to end: references, rename, diagnostics with codes and lint
# warnings, quick fixes, signature help. Usage: python3 tests/lsp_features.py (after a build).
import json, os, subprocess, sys, tempfile
here = os.path.dirname(os.path.abspath(__file__))
root = tempfile.mkdtemp()
os.makedirs(root + "/src")
open(root + "/firefly.toml", "w").write('[package]\nname = "p"\nversion = "0.1.0"\nmain = "src/main.ffx"\n')
open(root + "/src/shapes.ffx", "w").write("int area(int w, int h) { return w * h }\ndata class Box { int w, int h }\n")
open(root + "/src/main.ffx", "w").write("import shapes\nint total = shapes.area(2, 3)\nprint(totl)\nBox b = Box(1, 2)\nint unused = 5\nprint(total)\nList<int> l = new List<int>()\n")
sig = lambda: open(root + "/src/sig.ffx", "w")
p = subprocess.Popen([os.path.join(here, "..", "target", "release", "firefly"), "lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
def send(m):
    b = json.dumps(m).encode(); p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); p.stdin.flush()
def recv():
    h = b""
    while not h.endswith(b"\r\n\r\n"): h += p.stdout.read(1)
    n = int([l for l in h.decode().split("\r\n") if l.to_lower().startswith("content-length")][0].split(":")[1])
    return json.loads(p.stdout.read(n))
def req(i, method, params):
    send({"jsonrpc":"2.0","id":i,"method":method,"params":params})
    while True:
        m = recv()
        if m.get("id") == i: return m
        if m.get("method") == "textDocument/publishDiagnostics": diags.append(m)
diags = []
uri = "file://" + root + "/src/main.ffx"
text = open(root + "/src/main.ffx").read()
req(1, "initialize", {"capabilities": {}})
send({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri,"text":text,"languageId":"firefly","version":1}}})
r = req(2, "textDocument/references", {"textDocument":{"uri":uri},"position":{"line":1,"character":20}})
print("references:", sorted((x["uri"].split("/")[-1], x["range"]["start"]["line"]) for x in r["result"]))
r = req(3, "textDocument/rename", {"textDocument":{"uri":uri},"position":{"line":1,"character":20},"newName":"surface"})
print("rename files:", sorted(k.split("/")[-1] for k in r["result"]["changes"]))
r = req(4, "textDocument/rename", {"textDocument":{"uri":uri},"position":{"line":2,"character":1},"newName":"x"})
print("rename print:", r.get("error",{}).get("message"))
d = [x for x in diags if x["params"]["uri"] == uri][-1]["params"]["diagnostics"]
print("diagnostics:", [(x.get("code"), x["message"][:45]) for x in d])
r = req(5, "textDocument/codeAction", {"textDocument":{"uri":uri},"range":d[0]["range"],"context":{"diagnostics":d}})
r_actions = r["result"]
print("actions:", [a["title"] for a in r_actions])
sig().write("import shapes\nprint(shapes.area(4, \n")
uri2 = "file://" + root + "/src/sig.ffx"
send({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri2,"text":open(root + "/src/sig.ffx").read(),"languageId":"firefly","version":1}}})
r = req(6, "textDocument/signatureHelp", {"textDocument":{"uri":uri2},"position":{"line":1,"character":20}})
res = r["result"] or {}
print("signature:", [x["label"] for x in res.get("signatures", [])], "active param", res.get("activeParameter"))

# ---- by meaning: one spelling, several things
def program(name, text):
    u = "file://" + root + "/" + name + "/main.ffx"
    os.makedirs(root + "/" + name); open(root + "/" + name + "/main.ffx", "w").write(text)
    open(root + "/" + name + "/firefly.toml", "w").write('[package]\nname = "x"\nversion = "0.1.0"\n')
    send({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":u,"text":text,"languageId":"firefly","version":1}}})
    return u
count = [10]
def ask(u, method, line, col, **more):
    count[0] += 1
    return req(count[0], "textDocument/" + method, {"textDocument": {"uri": u}, "position": {"line": line, "character": col}, **more})
def renamed(u, text, line, col, new):
    """The program after a rename, or the error."""
    r = ask(u, "rename", line, col, newName=new)
    if "error" in r: return r["error"]["message"]
    rows = text.split("\n")
    for e in sorted(r["result"]["changes"][u], key=lambda e: (e["range"]["start"]["line"], -e["range"]["start"]["character"])):
        a, b = e["range"]["start"], e["range"]["end"]
        rows[a["line"]] = rows[a["line"]][:a["character"]] + e["newText"] + rows[a["line"]][b["character"]:]
    return "\n".join(rows)
meaning = """abstract class Shape {
    string name
    Shape(string name) { this.name = name }
    abstract float size()
    string text() { return "{name}: {size()}" }
}
class Square extends Shape {
    float side
    Square(float side) { super("square") this.side = side }
    override float size() { return side * side }
}
enum Color { Red, Mixed(int) }
T first<T>(List<T> xs) { T x = xs[0] return x }
string name = "outside"
int size = 3
Shape s = Square(side: 2.0)
print(name, size, s.name, s.size(), s.text())
Color c = Color.Red
print(match c { Red => "red", Mixed(n) => "mixed {n}" }, first([size]))
"""
u = program("meaning", meaning)
bad = []
def expect(what, got, want):
    if got != want: bad.append(what); print("FAIL", what, "\n--- got\n" + str(got) + "\n--- want\n" + str(want))
expect("local, not the field", renamed(u, meaning, 13, 8, "label"), meaning.replace('string name = "o', 'string label = "o').replace("print(name,", "print(label,"))
expect("field, not the local", renamed(u, meaning, 1, 12, "title"), meaning.replace("string name\n", "string title\n").replace("this.name", "this.title").replace("{name}:", "{title}:").replace("s.name", "s.title"))
expect("method and its override", renamed(u, meaning, 16, 30, "area"), meaning.replace("size()", "area()"))
expect("constructor argument", renamed(u, meaning, 8, 18, "width"), meaning.replace("Square(float side)", "Square(float width)").replace("this.side = side", "this.side = width").replace("side: 2.0", "width: 2.0"))
expect("enum value", renamed(u, meaning, 18, 16, "Crimson"), meaning.replace("Red", "Crimson"))
expect("class", renamed(u, meaning, 15, 11, "Quad"), meaning.replace("Square", "Quad"))
expect("type parameter", renamed(u, meaning, 12, 8, "Item"), meaning.replace("T first<T>(List<T> xs) { T x", "Item first<Item>(List<Item> xs) { Item x"))
expect("a name that is taken", renamed(u, meaning, 13, 8, "size"), "renaming to 'size' would break main.ffx:15: 'size' is already declared in this scope")
expect("a library method", renamed(u, meaning, 16, 1, "show"), "'print' is not defined in this project (built-in or standard library names cannot be renamed)")
expect("a keyword", renamed(u, meaning, 6, 1, "show"), "'class' is part of the language")
hidden = "int size = 1\nvoid show(int count) { print(size + count) }\nshow(2)\n"
u = program("hidden", hidden)
expect("a name that would hide another", renamed(u, hidden, 0, 5, "count"), "'count' already means something else at main.ffx:2")
expect("definition", ask(u, "definition", 1, 36)["result"]["range"]["start"], {"line": 1, "character": 14})
expect("highlight", [h["range"]["start"]["line"] for h in ask(u, "documentHighlight", 0, 5)["result"]], [0, 1])
units = "unit parsec\nmacro twice(x) { x + x }\nfloat<parsec> d = 3.0 parsec\nprint(d, twice(4))\n"
u = program("units", units)
expect("unit", renamed(u, units, 0, 6, "league"), units.replace("parsec", "league"))
expect("macro", renamed(u, units, 1, 8, "double"), units.replace("twice", "double"))
p.kill()
ok = ("Import `Box` from shapes" in [a["title"] for a in r_actions]) and res.get("activeParameter") == 1 and not bad
print("lsp: all passed" if ok else "lsp: FAILURES")
sys.exit(0 if ok else 1)
