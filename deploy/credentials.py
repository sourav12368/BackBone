"""Create once, verify in place or recover to a new server-side directory."""
import hashlib
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys
import tempfile

NAMES = ("FIELD_KEY", "POSTGRES_PASSWORD", "APP_DB_PASSWORD")


def require(condition):
    if not condition:
        raise ValueError()


def read_private(path, directory=False):
    meta = path.lstat()
    require(meta.st_uid == os.geteuid())
    if directory:
        require(stat.S_ISDIR(meta.st_mode) and stat.S_IMODE(meta.st_mode) == 0o700)
    else:
        require(stat.S_ISREG(meta.st_mode) and meta.st_nlink == 1
                and stat.S_IMODE(meta.st_mode) == 0o600)
        return path.read_bytes()


def age(data, *args):
    return subprocess.run(["age", *args], input=data, capture_output=True,
                          check=True, timeout=30).stdout


def digest(data):
    return hashlib.sha256(data).hexdigest().encode() + b"\n"


def verify(clear, sealed, manifest):
    require(re.fullmatch(rb"([0-9a-f]{64}\n){3}", clear))
    require(len(set(clear.splitlines())) == len(NAMES))
    require(manifest == digest(clear) + digest(sealed))


def check(store):
    read_private(store, directory=True)
    fields = [read_private(store / name) for name in NAMES]
    require(all(len(value) == 65 for value in fields))
    clear = b"".join(fields)
    verify(clear, read_private(store / "escrow.age"), read_private(store / "manifest"))


def main(operation, target, *args):
    os.umask(0o077)
    store = Path(target)
    require(store.is_absolute() and not store.is_symlink())
    if operation == "check" or (operation == "init" and store.exists()):
        check(store)
        return
    require(not store.exists())
    if operation in ("init", "rotate-db"):
        recipient, *prior = args
        public = Path(recipient).read_bytes().strip()
        require(re.fullmatch(rb"age1([a-z0-9]{58}|pq1[a-z0-9]{1952})", public))
        clear = b"".join(secrets.token_hex(32).encode() + b"\n" for _ in NAMES)
        if operation == "rotate-db":
            original, = map(Path, prior)
            check(original)
            clear = read_private(original / "FIELD_KEY") + clear[65:]
        else:
            require(not prior)
        sealed = age(clear, "-r", public.decode())
        manifest = digest(clear) + digest(sealed)
    elif operation == "recover":
        archive, record, identity = map(Path, args)
        read_private(identity)
        sealed, manifest = archive.read_bytes(), record.read_bytes()
        require(manifest[65:] == digest(sealed))
        clear = age(sealed, "-d", "-i", str(identity))
    else:
        raise ValueError()

    verify(clear, sealed, manifest)
    with tempfile.TemporaryDirectory(dir=store.parent) as tmp:
        stage = Path(tmp)
        for name, line in zip(NAMES, clear.splitlines(keepends=True)):
            (stage / name).write_bytes(line)
        (stage / "escrow.age").write_bytes(sealed)
        (stage / "manifest").write_bytes(manifest)
        check(stage)
        stage.rename(store)


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (OSError, ValueError, TypeError, subprocess.SubprocessError):
        sys.exit("Credential check failed. Keep services offline and verify custody.")
