"""Use temporary identities and the same field cipher and AAD as owner setup."""
from pathlib import Path
import os
import shutil
import subprocess
import sys
import tempfile

from nacl.bindings import (crypto_aead_xchacha20poly1305_ietf_decrypt as decrypt,
                           crypto_aead_xchacha20poly1305_ietf_encrypt as encrypt)


def run(command, ok=True):
    result = subprocess.run(command, capture_output=True)
    assert (result.returncode == 0) == ok
    assert all(value not in result.stdout + result.stderr for value in canaries)
    return result.stdout


def credentials(*args, ok=True):
    return run([sys.executable, "deploy/credentials.py", *args], ok)


os.umask(0o077)
canaries = []
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    store, new = root / "live", root / "recovered"
    identity, wrong = root / "identity", root / "wrong"
    recipient, archive, record = root / "public", root / "escrow", root / "record"
    for path in (identity, wrong):
        run(["age-keygen", "-o", path])
    recipient.write_bytes(run(["age-keygen", "-y", identity]))
    credentials("init", store, recipient)
    for name in ("FIELD_KEY", "POSTGRES_PASSWORD", "APP_DB_PASSWORD"):
        path = store / name
        assert path.stat().st_mode & 0o777 == 0o600
        canaries.append(path.read_bytes().strip())
    archive.write_bytes((store / "escrow.age").read_bytes())
    record.write_bytes((store / "manifest").read_bytes())
    assert all(value not in archive.read_bytes() for value in canaries)
    credentials("init", store, recipient)
    assert record.read_bytes() == (store / "manifest").read_bytes()
    rotated = root / "rotated"
    credentials("rotate-db", rotated, recipient, store)
    assert (rotated / "FIELD_KEY").read_bytes() == (store / "FIELD_KEY").read_bytes()
    for name in ("POSTGRES_PASSWORD", "APP_DB_PASSWORD"):
        assert (rotated / name).read_bytes() != (store / name).read_bytes()
    credentials("recover", new, archive, rotated / "manifest", identity, ok=False)
    assert not new.exists()
    nonce, seed = os.urandom(24), os.urandom(20)
    aad = b"totp.seed:00000000-0000-4000-8000-000000000001"
    cipher = encrypt(seed, aad, nonce, bytes.fromhex(canaries[0].decode()))
    key = store / "FIELD_KEY"
    key.chmod(0o644)
    credentials("check", store, ok=False)
    key.unlink()
    credentials("init", store, recipient, ok=False)
    assert not key.exists()
    shutil.rmtree(store)
    credentials("recover", new, archive, record, wrong, ok=False)
    assert not new.exists()
    credentials("recover", new, archive, record, identity)
    credentials("recover", new, archive, record, identity, ok=False)
    credentials("check", new)
    assert decrypt(cipher, aad, nonce, bytes.fromhex((new / "FIELD_KEY").read_text())) == seed
print("Verified custody, permissions, refusal cases and recovered field decryption")
