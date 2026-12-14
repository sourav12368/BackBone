"""One scheduled check. Only fixed event codes leave this process."""
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import ssl
import subprocess
import sys
import time
from urllib.parse import urlsplit

CODES = {"liveness", "readiness", "disk", "backup", "drill", "service", "heartbeat", "state"}


def request(url, payload=None):
    conn = None
    try:
        target = urlsplit(url)
        if target.scheme != "https" or not target.hostname or target.username or target.fragment:
            return False
        context = ssl.create_default_context(cafile=os.environ.get("SSL_CERT_FILE"))
        conn = http.client.HTTPSConnection(target.hostname, target.port, timeout=5, context=context)
        path = target.path + ("?" + target.query if target.query else "")
        if payload is None:
            conn.request("GET", path)
            return conn.getresponse().status == 200
        conn.request("POST", path or "/", json.dumps(payload), {"Content-Type": "application/json"})
        return 200 <= conn.getresponse().status < 300
    except (OSError, ValueError, http.client.HTTPException):
        return False
    finally:
        if conn:
            conn.close()


def recent(path, job, now, limit):
    try:
        result = json.loads(path.read_bytes())
        return (result["job"] == job and result["exit"] == 0 and result["stage"] == "complete"
                and 0 <= result["seconds"] < 7200
                and 0 <= now - path.stat().st_mtime <= limit - result["seconds"])
    except (OSError, KeyError, TypeError, ValueError):
        return False


def running_image(directory):
    try:
        active = directory / "active"
        slot = active.read_text().strip() if active.exists() else "blue"
        if slot not in ("blue", "green"):
            return None
        result = subprocess.run(["docker", "inspect", "--format", "{{.State.Running}} {{.Image}}",
                                 f"private-install-{slot}-1"], capture_output=True, timeout=5)
        match = re.fullmatch(rb"true (sha256:[a-f0-9]{64})\n", result.stdout)
        return match[1].decode() if result.returncode == 0 and match else None
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None


def check(directory, origin, receiver, external=False):
    now = int(time.time())
    state = directory / "monitor.json"
    failed = set()
    previous = set()
    image = None
    if state.exists():
        try:
            last = json.loads(state.read_bytes())
            previous = set(last["failed"])
            if not previous <= CODES:
                raise ValueError()
            if not 0 <= now - last["time"] <= 180:
                failed.add("heartbeat")
        except (OSError, ValueError, KeyError, TypeError):
            previous = set()
            failed.add("state")
    for path, name in (("/healthz", "liveness"), ("/readyz", "readiness")):
        if not request(origin + path):
            failed.add(name)
    if not external:
        usage = shutil.disk_usage(directory)
        if usage.free < usage.total * 0.15:
            failed.add("disk")
        image = running_image(directory)
        if not image:
            failed.add("service")
        for job, limit in (("backup", 86400), ("drill", 604800)):
            if not recent(directory / (job + ".json"), job, time.time(), limit):
                failed.add(job)
    event = {"alert": sorted(failed - previous), "recovered": sorted(previous - failed),
             "failed": sorted(failed), "heartbeat": True}
    print(json.dumps(event))
    if receiver and not request(receiver, event):
        print('{"alert":["delivery"]}')
        return 2  # Leave transitions unacknowledged for the next run.
    tmp = directory / "monitor.tmp"
    tmp.write_text(json.dumps({"failed": sorted(failed), "time": now, "image": image}))
    tmp.replace(state)
    return int(bool(failed))


if __name__ == "__main__":
    os.umask(0o077)
    try:
        config = Path("/etc/install/monitor.json")
        if config.stat().st_mode & 0o077:
            raise ValueError()
        settings = json.loads(config.read_bytes())
        sys.exit(check(Path("/var/lib/install"), settings["origin"].rstrip("/"),
                       settings.get("receiver"), settings.get("external", False)))
    except Exception:
        sys.exit('{"alert":["configuration"]}')
