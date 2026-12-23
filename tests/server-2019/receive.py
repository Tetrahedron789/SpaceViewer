"""Saves what the virtual machine sends with PUT into a folder."""

import http.server
import os
import sys


class Receiver(http.server.BaseHTTPRequestHandler):
    def do_PUT(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        path = os.path.join(sys.argv[1], os.path.basename(self.path))
        with open(path + ".part", "wb") as file:
            file.write(data)
        os.replace(path + ".part", path)
        self.send_response(204)
        self.end_headers()

    def log_message(self, *_):
        pass


# The guest reaches this address of the host as 10.0.2.2.
http.server.HTTPServer(("127.0.0.1", 8000), Receiver).serve_forever()
