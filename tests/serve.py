"""serve.py PORT [FOLDER]: the files of a folder on 127.0.0.1, for tests. Port 0: any free one.

`python3 -m http.server` first looks up the computer's own name, which takes minutes on some Macs;
until then every connection hangs.
"""
import functools
import http.server
import socketserver
import sys


class Server(http.server.ThreadingHTTPServer):
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


folder = sys.argv[2] if len(sys.argv) > 2 else "."
handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=folder)
server = Server(("127.0.0.1", int(sys.argv[1])), handler)
print("port", server.server_port, flush=True)
server.serve_forever()
