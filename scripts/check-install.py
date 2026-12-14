"""Exercise the real install command only in the disposable Compose CI job."""

import base64
import hmac
import os
import pty
import re
import secrets
import select
import time

if os.environ.get("GITHUB_ACTIONS") != "true":
    raise SystemExit("Requires the disposable CI database")

pid, terminal = pty.fork()
if pid == 0:
    os.environ["FIELD_KEY"] = secrets.token_hex(32)
    os.execvp("docker", ["docker", "compose", "run", "--rm", "-e", "FIELD_KEY",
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
            raise RuntimeError(f"Setup exited before {marker!r}")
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
step = int(time.time()) // 30
digest = hmac.digest(seed, step.to_bytes(8, "big"), "sha1")
offset = digest[-1] & 15
number = int.from_bytes(digest[offset:offset + 4], "big") & 0x7fffffff
answer(f"{number % 1_000_000:06d}".encode())
wait_for(b"owner account is ready")
if os.waitpid(pid, 0)[1] != 0:
    raise RuntimeError("Setup failed")
