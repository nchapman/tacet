#!/usr/bin/env python3
"""Bake a recommendation model bundle into the Docker image at build time.

Reads docker/model-manifest.json (pinned HF commit + per-file size/SHA-256), downloads
each file into <out>/<subdir>/, verifies size and SHA-256, and writes the verified-revision
stamp so the running app loads it without any runtime download. Depends only on the
manifest, so the Docker layer stays cached across application code changes.

    python3 docker/model-bake.py docker/model-manifest.json /baked
"""

import hashlib
import json
import os
import sys
import urllib.request
from pathlib import PurePosixPath

HF = "https://huggingface.co"


def sha256_file(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def verified(path, size, sha):
    return os.path.isfile(path) and os.path.getsize(path) == size and sha256_file(path) == sha


def main():
    manifest_path, out_base = sys.argv[1], sys.argv[2]
    m = json.load(open(manifest_path))
    target = os.path.join(out_base, m["subdir"])
    total = len(m["files"])
    for i, f in enumerate(m["files"], 1):
        rel = f["rel_path"]
        # Mirror bundle::validate_rel_path: refuse absolute paths and parent-dir components so
        # a malformed manifest cannot write outside the bundle directory (build runs as root).
        p = PurePosixPath(rel)
        if p.is_absolute() or ".." in p.parts:
            raise SystemExit(f"refusing unsafe bundle path: {rel}")
        dest = os.path.join(target, rel)
        if verified(dest, f["size"], f["sha256"]):
            print(f"[{i}/{total}] cached {rel}", flush=True)
            continue
        os.makedirs(os.path.dirname(dest), exist_ok=True)
        url = f"{HF}/{m['repo']}/resolve/{m['revision']}/{m['subdir']}/{rel}"
        tmp = dest + ".partial"
        print(f"[{i}/{total}] downloading {rel} ({f['size']} bytes)", flush=True)
        h = hashlib.sha256()
        size = 0
        with urllib.request.urlopen(url, timeout=300) as r, open(tmp, "wb") as out:
            while True:
                chunk = r.read(1 << 20)
                if not chunk:
                    break
                out.write(chunk)
                h.update(chunk)
                size += len(chunk)
        if size != f["size"] or h.hexdigest() != f["sha256"]:
            os.remove(tmp)
            raise SystemExit(f"verification failed for {rel}: size={size} sha256={h.hexdigest()}")
        os.replace(tmp, dest)
    with open(os.path.join(target, m["stamp_file"]), "w") as f:
        f.write(m["revision"] + "\n")
    print(f"baked {m['subdir']} ({total} files) -> {target}", flush=True)


if __name__ == "__main__":
    main()
