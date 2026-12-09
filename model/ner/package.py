#!/usr/bin/env python3
"""Build the NER model package `nemo-ner-<N>.tar.xz` that `nemo model install` installs.

The package holds the pinned model files from sources.json, the license and
notice files next to this script, and a `manifest.json` (format 1) with the
SHA-256 and size of every other file. Its entries sit inside one top-level
directory, `nemo-ner-<N>/`. The archive is reproducible: entries are sorted
and carry a fixed time, owner and mode, so the same inputs give the same bytes.

Usage: python3 model/ner/package.py --version <N> --out <dir> [--cache <dir>]

Downloads are checked against the size and SHA-256 pinned in sources.json
before they are used; a mismatch stops the build. Signing is done apart, by
the publish-model workflow.
"""

import argparse
import hashlib
import http.client
import json
import lzma
import os
import sys
import tarfile
import tempfile
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
MANIFEST_FORMAT = 1
CHUNK = 1024 * 1024
ATTEMPTS = 3


def sha256_of(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as file:
        while chunk := file.read(CHUNK):
            digest.update(chunk)
    return digest.hexdigest()


def download(url: str, partial: Path, size: int) -> tuple[int, str]:
    """Downloads url into partial; returns the bytes received and their SHA-256."""
    digest = hashlib.sha256()
    received = 0
    with urllib.request.urlopen(url, timeout=60) as response, partial.open("wb") as out:
        while chunk := response.read(CHUNK):
            received += len(chunk)
            if received > size:
                partial.unlink()
                sys.exit(f"{url} is larger than the pinned {size} bytes")
            digest.update(chunk)
            out.write(chunk)
    return received, digest.hexdigest()


def fetch(url: str, target: Path, size: int, sha256: str) -> None:
    """Downloads url into target, refusing more than size bytes or a wrong SHA-256."""
    if target.is_file() and target.stat().st_size == size and sha256_of(target) == sha256:
        print(f"cached {target.name}")
        return
    target.parent.mkdir(parents=True, exist_ok=True)
    partial = target.with_name(target.name + ".part")
    # Network errors (a dropped connection, a body cut short, a stalled read,
    # an HTTP error) are retried from the start; a size or SHA-256 mismatch
    # is not.
    for attempt in range(1, ATTEMPTS + 1):
        try:
            received, digest = download(url, partial, size)
            break
        except (OSError, http.client.HTTPException) as error:
            partial.unlink(missing_ok=True)
            if attempt == ATTEMPTS:
                sys.exit(f"cannot download {url} after {ATTEMPTS} attempts: {error}")
            print(f"download of {target.name} failed ({error}); retrying")
            time.sleep(5 * attempt)
    if received != size or digest != sha256:
        partial.unlink()
        sys.exit(f"{url} does not match the size and SHA-256 pinned in sources.json")
    partial.replace(target)
    print(f"downloaded {target.name}")


def build(version: int, out: Path, cache: Path) -> Path:
    sources = json.loads((HERE / "sources.json").read_text(encoding="utf-8"))
    base = f"https://huggingface.co/{sources['repository']}/resolve/{sources['revision']}"

    files: dict[str, Path] = {}
    for name, pinned in sources["files"].items():
        path = cache / name
        fetch(f"{base}/{pinned['path']}", path, pinned["size"], pinned["sha256"])
        files[name] = path
    for name in sources["license_files"]:
        files[name] = HERE / name

    manifest = {
        "format": MANIFEST_FORMAT,
        "version": str(version),
        "labels": sources["labels"],
        "special_tokens": sources["special_tokens"],
        "source": sources["source"],
        "license": sources["license"],
        "files": {
            name: {"sha256": sha256_of(path), "size": path.stat().st_size}
            for name, path in sorted(files.items())
        },
    }
    manifest_bytes = (json.dumps(manifest, indent=2) + "\n").encode("utf-8")

    out.mkdir(parents=True, exist_ok=True)
    archive = out / f"nemo-ner-{version}.tar.xz"
    top = f"nemo-ner-{version}"
    mtime = int(os.environ.get("SOURCE_DATE_EPOCH", "0"))

    def entry(name: str, size: int) -> tarfile.TarInfo:
        info = tarfile.TarInfo(f"{top}/{name}")
        info.size = size
        info.mtime = mtime
        info.mode = 0o644
        info.uid = info.gid = 0
        info.uname = info.gname = ""
        return info

    # Written to a temporary file in the same directory, then renamed.
    fd, temporary = tempfile.mkstemp(dir=out, prefix=f".{archive.name}.", suffix=".tmp")
    os.close(fd)
    try:
        with lzma.open(temporary, "wb", format=lzma.FORMAT_XZ, check=lzma.CHECK_CRC64) as xz:
            with tarfile.open(fileobj=xz, mode="w", format=tarfile.USTAR_FORMAT) as tar:
                with tempfile.TemporaryFile() as manifest_file:
                    manifest_file.write(manifest_bytes)
                    manifest_file.seek(0)
                    tar.addfile(entry("manifest.json", len(manifest_bytes)), manifest_file)
                for name, path in sorted(files.items()):
                    with path.open("rb") as file:
                        tar.addfile(entry(name, path.stat().st_size), file)
        # mkstemp creates the file readable only by its owner.
        os.chmod(temporary, 0o644)
        os.replace(temporary, archive)
    except BaseException:
        Path(temporary).unlink(missing_ok=True)
        raise
    return archive


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--version", required=True, help="package version N, a positive integer")
    parser.add_argument("--out", required=True, type=Path, help="directory for the archive")
    parser.add_argument(
        "--cache", type=Path, help="directory for downloads (default: a temporary one)"
    )
    args = parser.parse_args()
    if not args.version.isascii() or not args.version.isdigit() or args.version.startswith("0"):
        sys.exit("--version must be a positive integer without leading zeros")
    with tempfile.TemporaryDirectory() as scratch:
        cache = args.cache or Path(scratch)
        archive = build(int(args.version), args.out, cache)
    print(f"{archive} {sha256_of(archive)}")


if __name__ == "__main__":
    main()
