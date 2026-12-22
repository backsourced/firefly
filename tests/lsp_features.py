# Language-server features end to end: references, rename, diagnostics with codes and lint
# warnings, quick fixes, signature help. Usage: python3 tests/lsp_features.py (after a build).
import json, os, subprocess, sys, tempfile
here = os.path.dirname(os.path.abspath(__file__))
root = tempfile.mkdtemp()
os.makedirs(root + "/src")
open(root + "/firefly.toml", "w").write('[package]\nname = "p"\nversion = "0.1.0"\nmain = "src/main.ffx"\n')
open(root + "/src/shapes.ffx", "w").write("int area(int w, int h) { return w * h }\ndata class Box { int w, int h }\n")
open(root + "/src/main.ffx", "w").write("import shapes\nint total = shapes.area(2, 3)\nprint(totl)\nBox b = Box(1, 2)\nint unused = 5\nprint(total)\nList<int> l = new List<int>()\n")
open(root + "/src/sig.ffx", "w").write("import shapes\nprint(shapes.area(4, \n")
p = subprocess.Popen([os.path.join(here, "..", "target", "release", "firefly"), "lsp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
def send(m):
    b = json.dumps(m).encode(); p.stdin.write(b"Content-Length: %d\r\n\r\n" % len(b) + b); p.stdin.flush()
def recv():
    h = b""
    while not h.endswith(b"\r\n\r\n"): h += p.stdout.read(1)
    n = int([l for l in h.decode().split("\r\n") if l.lower().startswith("content-length")][0].split(":")[1])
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
uri2 = "file://" + root + "/src/sig.ffx"
send({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":uri2,"text":open(root + "/src/sig.ffx").read(),"languageId":"firefly","version":1}}})
r = req(6, "textDocument/signatureHelp", {"textDocument":{"uri":uri2},"position":{"line":1,"character":20}})
res = r["result"] or {}
print("signature:", [x["label"] for x in res.get("signatures", [])], "active param", res.get("activeParameter"))
p.kill()
ok = ("Import `Box` from shapes" in [a["title"] for a in r_actions]) and res.get("activeParameter") == 1
print("lsp: all passed" if ok else "lsp: FAILURES")
sys.exit(0 if ok else 1)
