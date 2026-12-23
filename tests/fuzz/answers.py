"""A server with damaged answers, for tests/fuzz/client.ffx: answers.py <seed>. Prints its port."""
import gzip, random, socket, sys, threading

r = random.Random(int(sys.argv[1]))
Z = gzip.compress(b"hello " * 50)
A = [
    b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nSet-Cookie: a=b; Path=/; Max-Age=10\r\n\r\nhello",
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;x\r\nhello\r\n3\r\nabc\r\n0\r\nT: x\r\n\r\n",
    b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: %d\r\n\r\n" % len(Z) + Z,
    b"HTTP/1.1 302 Found\r\nLocation: /x\r\nContent-Length: 0\r\n\r\n",
    b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n",
    b"HTTP/1.0 200 OK\r\n\r\nto the end",
    b"HTTP/1.1 404 Not Found\r\nContent-Type: text/html; charset=latin1\r\nContent-Length: 1\r\n\r\n\xe9",
]


def damage(s):
    for _ in range(max(1, r.randrange(-3, 5))):
        a = r.randrange(len(s) + 1)
        b = min(len(s), a + r.randrange(6))
        k = r.randrange(5)
        if k == 0: s = s[:a] + s[b:]
        elif k == 1: s = s[:a] + s[a:b] * r.randrange(2, 200) + s[b:]
        elif k == 2: s = s[:a]
        elif k == 3: s = s[:a] + bytes(r.randrange(256) for _ in range(r.randrange(1, 4))) + s[b:]
        else: s = s[:a] + r.choice([b"\r\n", b"\n", b":", b"\0", b"-1", b"99999999999999999999", b"ffffffffffffffff", b"0", b"http://", b"//", b"%"]) + s[b:]
    return s


def serve(c):
    with c:
        try:
            c.settimeout(5)
            while True:
                q = b""
                while b"\r\n\r\n" not in q:
                    p = c.recv(4096)
                    if not p: return
                    q += p
                whole = r.random() < 0.3
                c.sendall(r.choice(A[:5]) if whole else damage(r.choice(A)))
                if not whole: return
        except OSError:
            pass


s = socket.create_server(("127.0.0.1", 0))
print(s.getsockname()[1], flush=True)
while True:
    threading.Thread(target=serve, args=(s.accept()[0],), daemon=True).start()
