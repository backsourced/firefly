"""Sends damaged HTTP/1, HTTP/2 and WebSocket data to a server: server.py <port> <seed> <rounds> <pid>.
After each group the server must still answer, and must not have kept memory or files open."""
import os, random, socket, struct, sys, threading

port, seed, rounds, pid = (int(a) for a in sys.argv[1:5])
B = b"--b\r\nContent-Disposition: form-data; name=\"f\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n--b\r\nContent-Disposition: form-data; name=\"n\"\r\n\r\n12\r\n--b--\r\n"
H1 = [
    b"GET / HTTP/1.1\r\nHost: a\r\nCookie: a=b; session=xx.yy\r\nAccept-Encoding: gzip;q=0.5, *\r\n\r\n",
    b"GET /q/a%20b?x=1&y=%C3%A9&&z HTTP/1.1\r\nHost: a\r\n\r\nGET / HTTP/1.0\r\n\r\n",
    b"POST /form HTTP/1.1\r\nHost: a\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 12\r\n\r\na=1&b=%20+c&",
    b"POST /json HTTP/1.1\r\nHost: a\r\nContent-Length: 13\r\nExpect: 100-continue\r\n\r\n{\"a\": [1, 2]}",
    b"POST /json HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\n[1, 2\r\n1\r\n]\r\n0\r\nT: x\r\n\r\n",
    b"POST /parts HTTP/1.1\r\nHost: a\r\nContent-Type: multipart/form-data; boundary=b\r\nContent-Length: %d\r\n\r\n" % len(B) + B,
    b"POST /parts HTTP/1.1\r\nHost: a\r\nContent-Type: multipart/form-data; boundary=b\r\nTransfer-Encoding: chunked\r\n\r\n%x\r\n" % len(B) + B + b"\r\n0\r\n\r\n",
    b"GET /static/server.py HTTP/1.1\r\nHost: a\r\nRange: bytes=5-20\r\nIf-None-Match: \"x\"\r\n\r\n",
    b"GET /static/../../Cargo.toml HTTP/1.1\r\nHost: a\r\n\r\n",
    b"HEAD / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n",
]
WS = b"GET /ws HTTP/1.1\r\nHost: a\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Extensions: permessage-deflate\r\n\r\n"


def frame(kind, flags, stream, body):
    return struct.pack(">I", len(body))[1:] + bytes([kind, flags]) + struct.pack(">I", stream) + body


def literal(k, v):
    return b"\x00" + bytes([len(k)]) + k + bytes([len(v)]) + v


HEAD = b"\x82\x84\x86" + literal(b":authority", b"a")
POST = b"\x83\x86" + literal(b":path", b"/json") + literal(b":authority", b"a")
H2 = [
    frame(4, 0, 0, struct.pack(">HIHI", 4, 100, 5, 16384)),
    frame(1, 5, 1, HEAD), frame(1, 1, 3, HEAD[:4]), frame(9, 4, 3, HEAD[4:]),
    frame(1, 4, 5, POST), frame(0, 1, 5, b"[1, 2]"), frame(8, 0, 0, struct.pack(">I", 1000)),
    frame(8, 0, 5, struct.pack(">I", 0x7FFFFFFF)), frame(6, 0, 0, b"12345678"), frame(3, 0, 5, struct.pack(">I", 8)),
    frame(1, 0x2D, 7, b"\x02\x00\x00\x00\x00\x10" + HEAD + b"\x00\x00"), frame(2, 0, 9, b"\x00\x00\x00\x01\x10"),
    frame(7, 0, 0, struct.pack(">II", 1, 0)),
]


def ws_frame(r):
    op = r.choice([0, 1, 1, 2, 8, 9, 10, 3])
    data = bytes(r.randrange(256) for _ in range(r.choice([0, 1, 5, 125, 126, 300]))) if r.random() < 0.5 else b"text" * r.randrange(5)
    n = len(data) if r.random() < 0.9 else r.choice([0, 126, 127, 65536, 2**62])
    head = bytes([(0x80 if r.random() < 0.8 else 0) | (r.randrange(8) << 4 if r.random() < 0.1 else 0) | op])
    mask = bytes(r.randrange(256) for _ in range(4))
    if n < 126:
        head += bytes([0x80 | n])
    elif n < 65536:
        head += bytes([0x80 | 126]) + struct.pack(">H", n)
    else:
        head += bytes([0x80 | 127]) + struct.pack(">Q", n)
    return head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data))


def damage(r, s):
    for _ in range(max(1, r.randrange(-3, 5))):
        a = r.randrange(len(s) + 1)
        b = min(len(s), a + r.randrange(6))
        k = r.randrange(6)
        if k == 0: s = s[:a] + s[b:]
        elif k == 1: s = s[:a] + s[a:b] * r.randrange(2, 200) + s[b:]
        elif k == 2: s = s[:a]
        elif k == 3: s = s[:a] + bytes(r.randrange(256) for _ in range(r.randrange(1, 4))) + s[b:]
        elif k == 4: s = s[:a] + r.choice([b"\r\n", b"\n", b":", b" ", b"\0", b"%", b"-1", b"99999999999999999999", b"0", b";", b",", b"\"", b"/..", b"\xff", b"\x80"]) + s[b:]
        else: s = s[:a] + s[max(0, a - r.randrange(60)):a] + s[b:]
    return s


def send(data):
    s = socket.create_connection(("127.0.0.1", port), timeout=5)
    got = b""
    try:
        s.sendall(data)
        s.shutdown(socket.SHUT_WR)
        while True:
            c = s.recv(65536)
            if not c: return got
            got += c
    except (ConnectionError, BrokenPipeError):
        return got
    finally:
        s.close()


errors = []


def run(kind, n, seed):
    r = random.Random(seed)
    for _ in range(n):
        if kind == "http/1":
            data = damage(r, r.choice(H1))
            if r.random() < 0.3: data += r.choice(H1)
        elif kind == "http/2":
            fs = [damage(r, f) if r.random() < 0.15 else f for f in r.choices(H2, k=r.randrange(1, 12))]
            data = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n" + (H2[0] if r.random() < 0.8 else b"") + b"".join(fs)
        else:
            data = WS + b"".join(ws_frame(r) for _ in range(r.randrange(1, 8)))
            if r.random() < 0.3: data = damage(r, data)
        try:
            got = send(data)
            if b"[pack" + b"age]" in got: errors.append((kind, "a file from outside the folder", data))
            if got.startswith(b"HTTP/1.1 500"): errors.append((kind, "status 500", data))
        except socket.timeout:
            errors.append((kind, "no answer and no end within 5 s", data))
        except OSError as e:
            errors.append((kind, str(e), data))
        if len(errors) > 5: return


def memory():
    try:
        with open(f"/proc/{pid}/status") as f:
            return int([l for l in f if l.startswith("VmRSS")][0].split()[1]) // 1024
    except OSError:
        return 0


def files():
    try: return len(os.listdir(f"/proc/{pid}/fd"))
    except OSError: return 0


bad = False
for kind in ["http/1", "http/2", "websocket"]:
    before = files()
    ts = [threading.Thread(target=run, args=(kind, rounds // 4, seed * 100 + i)) for i in range(4)]
    for t in ts: t.start()
    for t in ts: t.join()
    r = b""
    try: r = send(H1[0])
    except OSError as e: errors.append((kind, f"the server is gone: {e}", b""))
    if not r.endswith(b"ok") and b"200 OK" not in r: errors.append((kind, "the server does not answer any more", r))
    if files() > before + 20: errors.append((kind, f"{files()} files open, {before} before", b""))
    if memory() > 500: errors.append((kind, f"{memory()} MB of memory in use", b""))
    for what, why, data in errors: print(f"{what}: {why}: {data[:600]!r}")
    print(f"{kind:<22} {rounds} connections, {memory()} MB, {files()} files open")
    bad = bad or bool(errors)
    errors.clear()
sys.exit(bad)
