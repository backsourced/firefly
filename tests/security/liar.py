"""Services that lie: liar.py <seed>. Prints three ports: a PostgreSQL server, a MySQL server and a web server that
answer with damaged, endless or misleading data."""
import gzip, random, socket, struct, sys, threading

rnd = random.Random(int(sys.argv[1]))


def pg(kind, body): return kind + struct.pack(">i", len(body) + 4) + body


def pg_cols(n, names): return pg(b"T", struct.pack(">h", n) + b"".join(x + b"\0" + b"\0" * 6 + struct.pack(">ihih", 23, 4, -1, 0) for x in names))


def pg_row(n, cells): return pg(b"D", struct.pack(">h", n) + b"".join(struct.pack(">i", k) + v for k, v in cells))


PG = [
    lambda: pg_cols(1, [b"a"]) + pg_row(1, [(2147483647, b"x")]),
    lambda: pg_cols(1, [b"a"]) + pg_row(5, [(1, b"x")]),
    lambda: pg_cols(32767, [b"a"]) + pg_row(1, [(1, b"x")]),
    lambda: pg_cols(-1, [b"a"]),
    lambda: pg_cols(2, [b"a", b"b"]) + pg_row(2, [(-7, b""), (1, b"1")]),
    lambda: b"D" + struct.pack(">i", 2147483647),
    lambda: b"D" + struct.pack(">i", -5),
    lambda: b"D" + struct.pack(">i", 0),
    lambda: pg(b"E", b"SERROR"),
    lambda: pg(b"E", b""),
    lambda: pg(b"C", b"\xff\xff"),
    lambda: pg(b"t", struct.pack(">h", 32767)),
    lambda: bytes(rnd.randrange(256) for _ in range(rnd.randrange(1, 60))),
]


def read(s, n):
    d = b""
    while len(d) < n:
        c = s.recv(n - len(d))
        if not c: raise OSError
        d += c
    return d


def pg_server(s, i):
    k = struct.unpack(">i", read(s, 4))[0]
    code = read(s, k - 4)[:4]
    if code == struct.pack(">i", 80877103):  # wants TLS
        s.sendall(b"N")
        k = struct.unpack(">i", read(s, 4))[0]
        read(s, k - 4)
    if i % 7 == 6:  # an endless password calculation, a proof that is none
        s.sendall(pg(b"R", struct.pack(">i", 10) + b"SCRAM-SHA-256\0\0"))
        first = s.recv(4096)
        nonce = first[first.rfind(b"r=") + 2:]
        s.sendall(pg(b"R", struct.pack(">i", 11) + b"r=" + nonce + b"x,s=AAAA,i=" + rnd.choice([b"4294967295", b"1", b"-1", b"x"])))
        s.recv(4096)
        s.sendall(pg(b"R", struct.pack(">i", 12) + b"v=AAAA"))
    s.sendall(pg(b"R", struct.pack(">i", 0)) + pg(b"Z", b"I"))
    s.recv(65536)
    s.sendall(pg(b"1", b"") + pg(b"2", b"") + PG[i % len(PG)]() + rnd.choice([b"", pg(b"C", b"SELECT 1\0") + pg(b"Z", b"I")]))


def my(body, n): return struct.pack("<I", len(body))[:3] + bytes([n & 255]) + body


MY = [b"\xff", b"\xfe", b"\xfd" + b"\xff" * 3, b"\xfe" + b"\xff" * 8, b"\x00", b"\x00\xff", b"\x01", b"\xfc\xff\xff", b"\x00\x01\x00\x00\x00\xff\xff\xff\xff\x00\x00\x00", b"\xfb/etc/passwd", b""]


def my_server(s, i):
    hello = b"\x0a8.0.0\0" + b"\1\0\0\0" + b"abcdefgh\0" + b"\xff\xf7\x21\2\0\xff\x81\x15" + b"\0" * 10 + b"ijklmnopqrst\0mysql_native_password\0"
    if i % 5 == 4: hello = hello[:rnd.randrange(len(hello))]
    s.sendall(my(hello, 0))
    s.recv(4096)
    s.sendall(my(b"\0\0\0\2\0\0\0", 2))
    for k in range(40):
        s.recv(65536)
        s.sendall(b"".join(my(rnd.choice(MY) + bytes(rnd.randrange(256) for _ in range(rnd.randrange(20))), 1 + j) for j in range(rnd.randrange(1, 5))))


BOMB = gzip.compress(b"\0" * (300 << 20), 6)


def web_server(s, i):
    head = b""
    while b"\r\n\r\n" not in head:
        c = s.recv(65536)
        if not c: return
        head += c
    path = head.split(b" ")[1]
    if path == b"/bomb":
        s.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(BOMB) + BOMB)
    elif path == b"/endless-head":
        for _ in range(100000): s.sendall(b"X-A: " + b"a" * 1000 + b"\r\n")
    elif path == b"/moved":  # to another name for this computer, which is another server to a client
        s.sendall(b"HTTP/1.1 302 Found\r\nLocation: http://localhost:%d/show\r\nContent-Length: 0\r\n\r\n" % s.getsockname()[1])
    else:
        s.sendall(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: %d\r\n\r\n" % len(head) + head)


def serve(l, handler):
    def one(s, i):
        s.settimeout(0.15 if handler is my_server else 20)
        try: handler(s, i)
        except (OSError, struct.error): pass
        s.close()
    i = 0
    while True:
        s, _ = l.accept()
        threading.Thread(target=one, args=(s, i), daemon=True).start()
        i += 1


ports = []
for h in (pg_server, my_server, web_server):
    l = socket.create_server(("127.0.0.1", 0))
    ports.append(l.getsockname()[1])
    t = threading.Thread(target=serve, args=(l, h))
    t.start()
print(*ports, flush=True)
