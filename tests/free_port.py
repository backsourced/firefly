"""Prints a free TCP port outside the range that systems use for outgoing connections."""
import random
import socket

while True:
    port = random.randrange(20000, 30000)
    with socket.socket() as s:
        try:
            s.bind(("127.0.0.1", port))
        except OSError:
            continue
    print(port)
    break
