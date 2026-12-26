"""Serve a single local Servo fixture, with an ephemeral TLS identity."""
import argparse
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import ssl

PAGE_PATH = "/probe.html"


def server(page, context=None):
    content = page.read_bytes()

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            if self.path != PAGE_PATH:
                self.send_error(404)
                return
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(content)))
            self.end_headers()
            self.wfile.write(content)

    endpoint = HTTPServer(("127.0.0.1", 0), Handler)
    if context is not None:
        endpoint.socket = context.wrap_socket(endpoint.socket, server_side=True)
    return endpoint


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("page", "certificate", "key", "ready"):
        parser.add_argument(name, type=Path)
    args = parser.parse_args()
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(args.certificate, args.key)
    with server(args.page, context) as endpoint:
        with args.ready.open("x", encoding="ascii") as ready:
            ready.write(f"https://127.0.0.1:{endpoint.server_port}{PAGE_PATH}\n")
        endpoint.serve_forever()


if __name__ == "__main__":
    main()
