"""Run in the disposable proxy drill container with no external network."""
import http.client
import os
import pathlib
import socket
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer


class Upstream(BaseHTTPRequestHandler):
    def do_POST(self):
        h = self.headers
        valid = (h.get_all("X-Forwarded-For") == [h["Expected"]]
                 and h.get_all("X-Forwarded-Proto") == ["https"]
                 and h.get_all("X-Forwarded-Host") == ["localhost:18443"]
                 and h["Origin"] == "https://foreign.invalid"
                 and not any(key in h for key in ("Forwarded", "X-Real-IP", "X-Client-IP")))
        self.send_response(204 if valid else 400)
        if self.path == "/board":
            self.send_header("Content-Security-Policy", "default-src 'none'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'")
        self.end_headers()

    do_GET = do_POST

    def log_message(self, *args):
        pass


def request(ip, path="/sign-in", method="POST"):
    conn = http.client.HTTPSConnection("localhost", 18443, context=context,
                                       source_address=(ip, 0), timeout=3)
    conn.request(method, path, headers={
        "Expected": ip, "Origin": "https://foreign.invalid",
        "X-Forwarded-For": "192.0.2.1, 192.0.2.2", "Forwarded": "for=192.0.2.3",
        "X-Real-IP": "192.0.2.4", "X-Client-IP": "192.0.2.5",
        "X-Forwarded-Proto": "http", "X-Forwarded-Host": "other.invalid",
    })
    response = conn.getresponse()
    response.read()
    conn.close()
    if response.status == 204:
        assert response.getheader("Strict-Transport-Security") == "max-age=31536000"
        policies = response.headers.get_all("Content-Security-Policy")
        assert policies and len(policies) == 1 and "frame-ancestors 'none'" in policies[0]
        if path == "/board":
            assert "script-src 'self'" in policies[0] and "connect-src 'self'" in policies[0]
        else:
            assert "default-src 'none'" in policies[0] and "script-src" not in policies[0]
        assert response.getheader("X-Content-Type-Options") == "nosniff"
    return response.status


with tempfile.TemporaryDirectory() as directory, HTTPServer(("127.0.0.1", 0), Upstream) as server:
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env = dict(os.environ, DOMAIN="localhost", HTTP_PORT="18080", HTTPS_PORT="18443",
               UPSTREAM=f"127.0.0.1:{server.server_port}", HOME=directory,
               XDG_CONFIG_HOME=directory, XDG_DATA_HOME=directory)
    proxy = subprocess.Popen(["caddy", "run", "--config", "deploy/Caddyfile"],
                             env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    try:
        root = pathlib.Path(directory, "caddy/pki/authorities/local/root.crt")
        # The CA file appears before Caddy has issued and loaded the leaf.
        # Wait for a verified handshake without spending an application attempt.
        for _ in range(150):
            if proxy.poll() is not None:
                raise RuntimeError("Proxy exited before TLS was ready")
            try:
                context = ssl.create_default_context(cafile=str(root))
                with socket.create_connection(("127.0.0.1", 18443), timeout=2) as raw:
                    with context.wrap_socket(raw, server_hostname="localhost"):
                        break
            except (FileNotFoundError, ConnectionRefusedError, ssl.SSLError):
                time.sleep(0.1)
        else:
            raise RuntimeError("Proxy did not serve a trusted localhost certificate")
        plain = http.client.HTTPConnection("localhost", 18080, timeout=3)
        plain.request("GET", "/healthz")
        redirect = plain.getresponse()
        assert redirect.status == 308 and redirect.getheader("Location").startswith("https://localhost")
        plain.close()
        first = "127.0.0.1"
        second = "::1" if sys.platform == "darwin" else "127.0.0.2"
        for _ in range(60):
            assert request(first) == 204
        assert request(first, "/password-reset") == 429
        assert request(first, "/accept-invite") == 429
        assert request(first, "/accept-invite/complete") == 429
        assert request(first, "/board", "GET") == 204
        assert request(second, "/password-reset/confirm") == 204
        for _ in range(60):
            assert request(first, "/gdpr/export", "GET") == 204
        for register in ("processing-register.csv", "breach-register.csv", "breach-register.pdf", "dpia-register.csv"):
            assert request(first, "/gdpr/" + register, "GET") == 429
        server.shutdown()
        server.server_close()
        assert request(first, "/healthz?token=CANARY", "GET") == 502
    finally:
        proxy.terminate()
        logs = proxy.communicate(timeout=10)[0]
        assert b"CANARY" not in logs
print("TLS, redirect, headers, origin, independent IP limits and log canary passed")
