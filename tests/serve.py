"""serve.py PORT: the files of the current directory on 127.0.0.1, for browser tests.

`python3 -m http.server` first looks up the computer's own name, which takes minutes on some Macs;
until then every connection hangs.
"""
import http.server
import socketserver
import sys


class Server(http.server.ThreadingHTTPServer):
    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = self.server_address[:2]


Server(("127.0.0.1", int(sys.argv[1])), http.server.SimpleHTTPRequestHandler).serve_forever()
