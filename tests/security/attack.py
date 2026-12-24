"""Attacks on a running Firefly server: attack.py <port> <process id of the server>. Each one stopped or misled a
server of Firefly 1.1 or earlier. The limits on time and memory are many times what an answer needs now, and a
small part of what the attack cost then."""
import os, re, socket, sys, threading, time

port, pid = int(sys.argv[1]), int(sys.argv[2])
bad = 0


def check(name, good, what=""):
    global bad
    print(("ok   " if good else "FAIL ") + name + (f": {what}" if what else ""))
    bad |= not good


def connect(timeout=30):
    s = socket.create_connection(("127.0.0.1", port), timeout=timeout)
    s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    return s


def ask(data, timeout=30):
    s, d = connect(timeout), b""
    try:
        s.sendall(data)
        while True:
            head, end, body = d.partition(b"\r\n\r\n")
            length = re.search(rb"content-length: (\d+)", head.lower())
            if end and length and len(body) >= int(length[1]): break
            c = s.recv(65536)
            if not c: break
            d += c
    except OSError as e:
        d += b"<%s>" % type(e).__name__.encode()
    s.close()
    return d


def get(path, more=b""): return ask(b"GET " + path + b" HTTP/1.1\r\nHost: x\r\n" + more + b"\r\n")


def proc(name):
    """a number out of /proc, 0 on other systems"""
    try:
        if name == "cpu":
            f = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()
            return (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK")
        return int(re.search(r"VmRSS:\s+(\d+)", open(f"/proc/{pid}/status").read())[1]) // 1024
    except OSError:
        return 0


# ---- a range whose end is the largest number: ended the whole server
for r in (b"0-9223372036854775807", b"-9223372036854775808", b"--9223372036854775808", b"9223372036854775807-", b"5-1", b"0-0,0-0"):
    d = get(b"/static/a.txt", b"Range: bytes=" + r + b"\r\n")
    check(f"range {r.decode()}", d[:12] in (b"HTTP/1.1 206", b"HTTP/1.1 416", b"HTTP/1.1 200"), d[:12].decode())
check("still there", get(b"/").endswith(b"ok"))

# ---- lines smuggled into the answer
for path in (b"/go?to=/x%0d%0aSet-Cookie:%20evil=1", b"/header?v=a%0d%0aEvil:%201", b"/cookie?v=a%0d%0aEvil:%201", b"/header?v=a%0aEvil:%201"):
    head = get(path).split(b"\r\n\r\n")[0].lower()
    lines = re.split(rb"[\r\n]+", head)
    check("one line stays one: " + path.decode(), not any(l.startswith((b"evil", b"set-cookie: evil")) for l in lines))
check("a cookie keeps to its value", b"; domain=evil" not in get(b"/cookie?v=a;%20Domain=evil").lower())

# ---- files outside the folder
for path in (b"/static/../secret.txt", b"/static/..%2fsecret.txt", b"/static/%2e%2e/secret.txt", b"/static/..%5csecret.txt", b"/static//etc/passwd", b"/static/a.txt%00.png", b"/static/%2e%2e%2f%2e%2e%2fetc/passwd"):
    d = get(path)
    check("no way out: " + path.decode(), b"SECRET" not in d and b"root:" not in d and d[9:12] in (b"400", b"403", b"404"), d[9:12].decode())

# ---- requests that two servers would read in two ways
for name, head, body in (
    ("both lengths", b"Content-Length: 5\r\nTransfer-Encoding: chunked\r\n", b"0\r\n\r\nGET / HTTP/1.1\r\n\r\n"),
    ("two lengths", b"Content-Length: 5\r\nContent-Length: 6\r\n", b"hello!"),
    ("a signed length", b"Content-Length: +5\r\n", b"hello"),
    ("a space before the colon", b"Content-Length : 5\r\n", b"hello"),
    ("a folded line", b"X: a\r\n b\r\nContent-Length: 0\r\n", b""),
    ("a length past the largest number", b"Content-Length: 18446744073709551617\r\n", b"x"),
    ("a chunk size past the largest number", b"Transfer-Encoding: chunked\r\n", b"10000000000000001\r\nx\r\n0\r\n\r\n"),
    ("a control character in the target", None, None),
):
    d = ask(b"GET /\x01 HTTP/1.1\r\nHost: x\r\n\r\n") if head is None else ask(b"POST /len HTTP/1.1\r\nHost: x\r\n" + head + b"\r\n" + body)
    check("refused: " + name, d[9:10] == b"4" and d.count(b"HTTP/1.1 ") == 1, d[:30].split(b"\r")[0].decode("latin1"))

# ---- requests sent on and on without reading the answers
m = proc("memory")
s = connect()
s.sendall(b"GET /big HTTP/1.1\r\nHost: x\r\n\r\n" * 400)
most = 0
for _ in range(12):
    time.sleep(0.25)
    most = max(most, proc("memory"))
check("answers nobody reads", most - m < 200, f"{most - m} MB for 11 KB")
s.close()

# ---- a body in very many pieces
c, t, s = proc("cpu"), time.time(), connect()
s.sendall(b"POST /len HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n")
piece, sent = b"1\r\nx\r\n" * 200, 0
while time.time() - t < 3:
    s.sendall(piece)
    sent += 1
    time.sleep(0.0005)
s.sendall(b"0\r\n\r\n")
check("a body in small chunks", s.recv(4096).endswith(str(sent * 200).encode()) and proc("cpu") - c < 2.5, f"{sent * 200} chunks")
s.close()

# ---- a trailer without an end
s, d = connect(), b""
s.sendall(b"POST /len HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n")
try:
    for _ in range(3000): s.sendall(b"X-A: " + b"a" * 1000 + b"\r\n")
    d = s.recv(4096)
except OSError:
    d = b"closed"
check("an endless trailer", d == b"closed" or d[9:10] == b"4" or not d)

# ---- a form with very many parts
b = b'--b\r\nContent-Disposition: form-data; name="a"\r\n\r\n\r\n' * 180000 + b"--b--\r\n"
t = time.time()
d = ask(b"POST /form HTTP/1.1\r\nHost: x\r\nContent-Type: multipart/form-data; boundary=b\r\nContent-Length: %d\r\n\r\n" % len(b) + b, 90)
check("a form with 180000 parts", d.startswith(b"HTTP/1.1") and time.time() - t < 10, f"{time.time() - t:.1f} s")

# ---- very many tiny WebSocket frames
s, c = connect(), proc("cpu")
s.sendall(b"GET /ws HTTP/1.1\r\nHost: x\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n")
s.recv(4096)
th = threading.Thread(target=lambda: s.sendall(b"\x8a\x80\0\0\0\0" * 1000000), daemon=True)
th.start()
t, worst = time.time(), 0
while time.time() - t < 25 and (th.is_alive() or time.time() - t < 1):
    a = time.time()
    get(b"/")
    worst = max(worst, time.time() - a)
check("a million tiny frames", not th.is_alive() and proc("cpu") - c < 5, f"{proc('cpu') - c:.1f} s of work, others waited {worst:.2f} s")
s.close()
check("still there at the end", get(b"/").endswith(b"ok"))
sys.exit(bad)
