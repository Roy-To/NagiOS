from http.client import HTTPResponse
import socket
import ssl
import subprocess
import threading
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from urllib.error import HTTPError, URLError
from urllib.request import HTTPSHandler, ProxyHandler, build_opener

import local_https
from local_https import PAGE_PATH, server


class LocalServerTests(unittest.TestCase):
    def test_serves_only_fixture_at_the_one_path(self):
        with TemporaryDirectory() as tmp:
            page = Path(tmp) / "page.html"
            page.write_bytes(b"<h1>fixture</h1>")
            certificate = Path(tmp) / "certificate.pem"
            key = Path(tmp) / "key.pem"
            subprocess.run([
                "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes",
                "-days", "1", "-subj", "/CN=Servo local fixture",
                "-addext", "subjectAltName=IP:127.0.0.1,DNS:nagi-servo-probe.invalid",
                "-keyout", str(key), "-out", str(certificate),
            ], check=True, capture_output=True)
            context = local_https.server_context(certificate, key)
            self.assertEqual(context.minimum_version, ssl.TLSVersion.TLSv1_2)
            with server(page, context) as endpoint:
                host, port = endpoint.server_address
                self.assertEqual(host, "127.0.0.1")
                self.assertGreater(port, 0)
                thread = threading.Thread(target=endpoint.serve_forever)
                thread.start()
                try:
                    url = f"https://{host}:{port}"
                    with self.assertRaises(URLError) as untrusted:
                        build_opener(ProxyHandler({})).open(url + PAGE_PATH, timeout=5)
                    self.assertIsInstance(untrusted.exception.reason, ssl.SSLCertVerificationError)
                    trust = ssl.create_default_context(cafile=str(certificate))
                    trust.minimum_version = ssl.TLSVersion.TLSv1_2
                    request = build_opener(ProxyHandler({}), HTTPSHandler(context=trust))
                    with request.open(url + PAGE_PATH, timeout=5) as response:
                        self.assertEqual(response.read(), page.read_bytes())
                    with self.assertRaises(HTTPError) as failure:
                        request.open(url + "/unexpected", timeout=5)
                    self.assertEqual(failure.exception.code, 404)
                    # The broker supplies a connected stream, but TLS still authenticates
                    # the URL name against the certificate.
                    broker_host = "nagi-servo-probe.invalid"
                    with socket.create_connection((host, port), timeout=5) as stream:
                        with trust.wrap_socket(stream, server_hostname=broker_host) as secured:
                            secured.sendall(
                                f"GET {PAGE_PATH} HTTP/1.1\r\nHost: {broker_host}\r\n"
                                "Connection: close\r\n\r\n".encode("ascii")
                            )
                            with HTTPResponse(secured) as response:
                                response.begin()
                                self.assertEqual(response.status, 200)
                                self.assertEqual(response.read(), page.read_bytes())
                    with socket.create_connection((host, port), timeout=5) as stream:
                        with self.assertRaises(ssl.SSLCertVerificationError):
                            trust.wrap_socket(stream, server_hostname="different.invalid")
                finally:
                    endpoint.shutdown()
                    thread.join()
