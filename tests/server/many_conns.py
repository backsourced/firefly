# Many-connections smoke test (tests/server.sh): N idle keep-alive connections, each after one
# request; the server must stay at a handful of threads and still answer on every connection.
import os, socket, subprocess, sys
port, n, pid = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
def threads():
    """Threads of the server; None where there is no simple way to tell (Windows)."""
    if os.path.exists(f"/proc/{pid}/status") and sys.platform == "linux":
        for l in open(f"/proc/{pid}/status"):
            if l.startswith("Threads:"): return int(l.split()[1])
    if sys.platform == "darwin":
        return len(subprocess.run(["ps", "-M", "-p", pid], capture_output=True, text=True).stdout.splitlines()) - 1
socks = []
for i in range(n):
    s = socket.create_connection(("127.0.0.1", port))
    s.sendall(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
    socks.append(s)
ok = 0
for s in socks:
    s.settimeout(10)
    d = b""
    while not d.endswith(b"ok"):
        c = s.recv(4096)
        if not c: break
        d += c
    ok += d.startswith(b"HTTP/1.1 200")
t = threads()
# second round on the same (idle) connections
ok2 = 0
for s in socks: s.sendall(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
for s in socks:
    d = b""
    while not d.endswith(b"ok"):
        c = s.recv(4096)
        if not c: break
        d += c
    ok2 += d.startswith(b"HTTP/1.1 200")
print(f"{ok}/{n} answered, {ok2}/{n} answered again on the same connections, server threads: {t if t is not None else 'not counted'}")
sys.exit(0 if ok == n and ok2 == n and (t is None or 0 < t < 40) else 1)
