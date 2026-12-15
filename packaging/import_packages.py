"""Validate a batch before adding immutable package files to a flat APT archive."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def identity(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError(f"Expected a regular package file at {path}")
    result = subprocess.run(["dpkg-deb", "--show", "--showformat",
                             "${Package}\\t${Version}\\t${Architecture}", str(path)],
                            check=True, capture_output=True, text=True)
    fields = tuple(result.stdout.split("\t"))
    if len(fields) != 3 or not all(fields):
        raise ValueError(f"Invalid package metadata in {path}")
    with path.open("rb") as stream:
        return fields, hashlib.file_digest(stream, "sha256").hexdigest()


def import_packages(source, dest, ledger):
    incoming = sorted(source.glob("*.deb"))
    if not incoming:
        raise ValueError(f"No packages found in {source}")
    published = {}
    if ledger:
        for item in json.loads(ledger.read_text())["packages"]:
            key = item["package"], item["version"], item["architecture"]
            if published.setdefault(key, item["sha256"]) != item["sha256"]:
                raise ValueError(f"Conflicting DesOS ledger entries for {key}")
    existing = {}
    for old in dest.glob("*.deb"):
        key, digest = identity(old)
        if existing.setdefault(key, digest) != digest:
            raise ValueError(f"Conflicting existing packages for {key}")
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        batch = []
        for item in incoming:
            if item.is_symlink() or not item.is_file():
                raise ValueError(f"Invalid package input {item}")
            staged = Path(tmp) / item.name
            shutil.copyfile(item, staged)
            key, digest = identity(staged)
            target = dest / item.name
            if target.is_symlink() or (target.exists() and identity(target) != (key, digest)):
                raise ValueError(f"Refusing to replace {target}. Raise the version.")
            if key in existing and existing[key] != digest:
                raise ValueError(f"Different bytes already exist for {key}. Raise the version.")
            if key in published and published[key] != digest:
                raise ValueError(f"Different DesOS bytes for {key}. Raise the version.")
            if key not in existing:
                existing[key] = digest
                batch.append((staged, target))
        for staged, target in batch:
            os.link(staged, target)  # Fails if a competing writer claimed the filename.


if __name__ == "__main__":
    source, dest = map(Path, sys.argv[1:])
    default = Path(__file__).resolve().parents[2] / "desos/image/package-ledger.json"
    explicit = os.environ.get("DESOS_PACKAGE_LEDGER")
    import_packages(source, dest, Path(explicit) if explicit else default if default.exists() else None)
