"""Exercise the real install command only in the disposable Compose CI job."""

import base64
import csv
import hmac
import http.client
import io
import json
import os
import pty
import re
import secrets
import select
import subprocess
import sys
import time
import zipfile
from urllib.parse import urlencode

if os.environ.get("GITHUB_ACTIONS") != "true":
    raise SystemExit("Requires the disposable CI database")

vps = sys.argv[1:] == ["--vps"]
pid, terminal = pty.fork()
if pid == 0:
    if vps:
        os.execl("/opt/install/deploy/install.sh", "install.sh")
    os.execvp("docker", ["docker", "compose", "run", "--rm",
                         "migrate", "install"])

password = secrets.token_hex(20).encode()


def wait_for(marker):
    output = b""
    deadline = time.monotonic() + 45
    while marker not in output:
        if time.monotonic() > deadline or not select.select([terminal], [], [], 45)[0]:
            raise RuntimeError(f"Timed out awaiting {marker!r}")
        try:
            chunk = os.read(terminal, 4096)
        except OSError:
            chunk = b""
        if not chunk:
            # Never include terminal output, credentials or TOTP material.
            stage = re.findall(rb"Installer step ([a-z]+)", output)
            step_name = stage[-1].decode() if stage else "startup"
            raise RuntimeError(f"Setup exited during {step_name} before {marker!r}")
        output += chunk
    if password in output:
        raise RuntimeError("Password echoed by terminal")
    return output


def answer(value):
    time.sleep(0.2)  # Allow hidden-input mode to take effect inside the container.
    os.write(terminal, value + b"\r")


for prompt, value in [
    (b"Company name", b"Fixture"),
    (b"name", b"Test"),
    (b"email address", b"owner@example.invalid"),
    (b"256 characters", password),
    (b"password again", password),
]:
    wait_for(prompt)
    answer(value)

screen = wait_for(b"six-digit code")
seed = base64.b32decode(re.search(rb"\b[A-Z2-7]{32}\b", screen)[0])
if time.time() % 30 > 27:
    time.sleep(3)
def code(step):
    digest = hmac.digest(seed, step.to_bytes(8, "big"), "sha1")
    offset = digest[-1] & 15
    number = int.from_bytes(digest[offset:offset + 4], "big") & 0x7fffffff
    return f"{number % 1_000_000:06d}".encode()


step = int(time.time()) // 30
answer(code(step))
wait_for(b"owner account is ready")
if vps:
    wait_for(b"Install ready")
if os.waitpid(pid, 0)[1] != 0:
    raise RuntimeError("Setup failed")
if vps:
    sys.exit(0)


def post(path, expected, body="", cookie=None, origin="http://localhost:8080"):
    headers = {"Content-Type": "application/x-www-form-urlencoded"}
    if origin:
        headers["Origin"] = origin
    if cookie:
        headers["Cookie"] = cookie
    conn = http.client.HTTPConnection("127.0.0.1", 8080, timeout=10)
    conn.request("POST", path, body, headers)
    response = conn.getresponse()
    response.read()
    conn.close()
    if response.status != expected:
        raise RuntimeError(f"{path} expected {expected}, got {response.status}")
    return response.getheader("Set-Cookie", "")


def form(counter):
    return urlencode({"email": "owner@example.invalid", "password": password,
                      "code": code(counter)})


post("/sign-in", 403, form(step), origin=None)
post("/sign-in", 403, form(step), origin="https://other.invalid")
post("/sign-in", 401, form(step))
time.sleep(max(0, (step + 1) * 30 + 1 - time.time()))
body = form(int(time.time()) // 30)
header = post("/sign-in", 204, body)
cookie, *attributes = header.split("; ")
if not re.fullmatch(r"__Host-session=[0-9a-f]{64}", cookie) or set(attributes) != {
        "Secure", "HttpOnly", "SameSite=Strict", "Path=/", "Max-Age=28800"}:
    raise RuntimeError("Invalid session cookie")
post("/sign-in", 401, body)


def get_export(status):
    conn = http.client.HTTPConnection("127.0.0.1", 8080, timeout=10)
    conn.request("GET", "/gdpr/export", headers={"Cookie": cookie})
    response = conn.getresponse()
    payload = response.read()
    headers = {key.lower(): value for key, value in response.getheaders()}
    conn.close()
    if response.status != status:
        raise RuntimeError(f"/gdpr/export expected {status}, got {response.status}")
    return headers, payload


export_headers, export_archive = get_export(200)
if export_headers.get("content-type") != "application/zip" or \
        "no-store" not in export_headers.get("cache-control", "") or \
        "attachment;" not in export_headers.get("content-disposition", ""):
    raise RuntimeError("Personal data export headers are unsafe")
with zipfile.ZipFile(io.BytesIO(export_archive)) as archive:
    if archive.testzip() is not None:
        raise RuntimeError("Personal data export ZIP failed CRC validation")
    expected = {
        "personal-data.json", "person.csv", "company.csv", "credentials.csv",
        "authenticator.csv", "roles.csv", "teams.csv", "groups.csv",
        "permissions.csv", "sessions.csv", "events.csv", "activity.csv", "consents.csv",
        "password_resets.csv", "password_reset_history.csv",
    }
    if set(archive.namelist()) != expected:
        raise RuntimeError("Personal data export is missing a collection")
    exported = json.loads(archive.read("personal-data.json"))
    if exported["person"]["email"] != "owner@example.invalid":
        raise RuntimeError("Personal data export returned the wrong person")
    if exported.get("password_resets") != [] or exported.get("password_reset_history") != []:
        raise RuntimeError("Fresh install unexpectedly contains password-reset metadata")
    reset_rows = csv.DictReader(io.StringIO(archive.read("password_resets.csv").decode()))
    if reset_rows.fieldnames != [
            "requested_at", "updated_at", "expires_at", "request_status", "delivery_status"
    ] or list(reset_rows):
        raise RuntimeError("Password-reset CSV does not match the JSON export")
    reset_history = csv.DictReader(
        io.StringIO(archive.read("password_reset_history.csv").decode()))
    if reset_history.fieldnames != ["occurred_at", "status"] or list(reset_history):
        raise RuntimeError("Password-reset history CSV does not match the JSON export")
    event_headers = next(csv.reader(io.StringIO(archive.read("events.csv").decode())))
    if "attempts" in event_headers:
        raise RuntimeError("Personal data export exposed event worker counters")
    person_rows = list(csv.DictReader(io.StringIO(archive.read("person.csv").decode())))
    if len(person_rows) != 1 or person_rows[0]["email"] != "owner@example.invalid":
        raise RuntimeError("Personal data CSV does not match the JSON export")
    serialised = json.dumps(exported)
    for secret in (
            "password_hash", "seed_enc", "token_hash", "outbox_enc", "code_digest",
            "lease", "attempts", "next_attempt", "reset_code", "ciphertext",
    ):
        if secret in serialised:
            raise RuntimeError(f"Personal data export exposed {secret}")


def read_plugins(path, status):
    conn = http.client.HTTPConnection("127.0.0.1", 8080, timeout=10)
    conn.request("GET", path, headers={"Cookie": cookie})
    response = conn.getresponse()
    payload = response.read()
    conn.close()
    if response.status != status:
        raise RuntimeError(f"{path} expected {status}, got {response.status}")
    if path == "/settings/region":
        if b"access" not in payload or b'name="currency"' in payload:
            raise RuntimeError("Expected a refusal without a settings form")
        return None
    return json.loads(payload) if payload else None


post("/api/plugins", 409, "plugin=leads&enabled=true", cookie)
post("/api/plugins", 204, "plugin=my_work&enabled=true", cookie)
post("/api/plugins", 204, "plugin=leads&enabled=true", cookie)
post("/api/plugins", 409, "plugin=my_work&enabled=false", cookie)
if read_plugins("/api/plugins", 200) != ["leads", "my_work"]:
    raise RuntimeError("Enabled plugins missing")
read_plugins("/api/plugins/leads", 200)
post("/api/plugins", 204, "plugin=leads&enabled=false", cookie)
read_plugins("/api/plugins/leads", 404)
if read_plugins("/api/plugins", 200) != ["my_work"]:
    raise RuntimeError("Disabled plugin still visible")

def fixture_sql(statement):
    result = subprocess.run(
        ["docker", "compose", "exec", "-T", "db", "psql", "-U", "postgres",
         "-XAt", "-v", "ON_ERROR_STOP=1"],
        input=statement, capture_output=True, text=True, check=True)
    return result.stdout.strip()


subprocess.run(["node", "scripts/check-screens.cjs"], input=cookie, text=True, check=True)
regional = "locale=en-GB&timezone=UTC&currency=GBP&week_start=1"
post("/settings/region", 403, regional, cookie, origin="https://other.invalid")
snapshot = """SELECT timezone,currency,week_start,
    (SELECT count(*) FROM event WHERE kind='settings.changed'),
    (SELECT count(*) FROM audit_entry WHERE action='core.regional_save') FROM company;"""
if fixture_sql(snapshot) != "Europe/Paris|EUR|7|1|1":
    raise RuntimeError("Unexpected settings, event or audit count")

# Withdraw privileges on the disposable fixture while its session remains active.
fixture_sql("UPDATE role SET superadmin=false WHERE superadmin;")
read_plugins("/settings/region", 403)
post("/settings/region", 403, regional, cookie)
if fixture_sql(snapshot) != "Europe/Paris|EUR|7|1|1":
    raise RuntimeError("Refused settings request wrote data")

post("/sign-out", 403, cookie=cookie, origin=None)
if "Max-Age=0" not in post("/sign-out", 204, cookie=cookie):
    raise RuntimeError("Session cookie not cleared")
post("/sign-out", 401, cookie=cookie)
if get_export(401)[1]:
    raise RuntimeError("Expired session downloaded a personal data export")
