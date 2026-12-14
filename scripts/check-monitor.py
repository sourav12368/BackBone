"""Exercise real HTTPS probes and notification delivery with synthetic inputs."""
from contextlib import redirect_stdout
from http.server import BaseHTTPRequestHandler, HTTPServer
from io import StringIO
import json
import os
from pathlib import Path
import ssl
import sys
from tempfile import TemporaryDirectory
import threading
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "deploy"))
import monitor

received = []
output = StringIO()


class Receiver(BaseHTTPRequestHandler):
    ready = True
    deliver = True

    def do_GET(self):
        self.send_response(200 if self.ready or self.path == "/healthz" else 503)
        self.end_headers()
        self.wfile.write(b"CANARY")

    def do_POST(self):
        received.append(json.loads(self.rfile.read(int(self.headers["Content-Length"]))))
        self.send_response(204 if self.deliver else 500)
        self.end_headers()

    def log_message(self, *args):
        pass


with TemporaryDirectory() as tmp, HTTPServer(("127.0.0.1", 0), Receiver) as server:
    root = Path(tmp)
    ssl_context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ssl_context.load_cert_chain(sys.argv[1], sys.argv[2])
    os.environ["SSL_CERT_FILE"] = sys.argv[1]
    server.socket = ssl_context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    origin = f"https://localhost:{server.server_port}"

    def run():
        with redirect_stdout(output):
            return monitor.check(root, origin, origin + "/CANARY")

    def good(job):
        (root / (job + ".json")).write_text(json.dumps(
            dict(job=job, stage="complete", exit=0, seconds=3, extra="CANARY")))

    good("backup")
    good("drill")
    with patch.object(monitor, "running_image", return_value="sha256:" + "a" * 64) as image:
        assert run() == 0 and received[-1]["failed"] == []
        Receiver.ready = False
        Receiver.deliver = False
        assert run() == 2
        Receiver.deliver = True
        assert run() == 1 and received[-1]["alert"] == ["readiness"]
        assert run() == 1 and received[-1]["alert"] == []
        Receiver.ready = True
        image.return_value = None
        os.utime(root / "backup.json", (1, 1))
        (root / "drill.json").write_text('{"exit":1,"reason":"CANARY"}')
        (root / "monitor.json").write_text('{"time":1,"failed":["readiness"]}')
        with patch("shutil.disk_usage") as disk:
            disk.return_value.free, disk.return_value.total = 1, 100
            assert run() == 1
        assert received[-1]["alert"] == ["backup", "disk", "drill", "heartbeat", "service"]
        assert received[-1]["recovered"] == ["readiness"]
        good("backup")
        good("drill")
        image.return_value = "sha256:" + "a" * 64
        assert run() == 0 and len(received[-1]["recovered"]) == 5
    server.shutdown()
    server.server_close()
    with redirect_stdout(output):
        assert monitor.check(root, origin, None, external=True) == 1
    assert json.loads((root / "monitor.json").read_text())["failed"] == ["liveness", "readiness"]
    assert "CANARY" not in output.getvalue() + json.dumps(received)
    assert "delivery" in output.getvalue()
print("HTTPS alerts, retry, deduplication, recovery and privacy checks passed")
