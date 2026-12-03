#!/usr/bin/env python3
"""Generate the model manifests from a pinned Hugging Face commit.

Fetches each variant's file tree (sizes + LFS SHA-256) and computes SHA-256 for non-LFS
files by downloading them. Writes the Rust runtime manifest and the Docker build-time bake
manifest (mini) to docker/model-manifest.json, so both stay in sync from one source. All
network work completes before either file is touched, and each is written atomically, so a
failure (HF outage, 404, rate limit) cannot truncate the checked-in manifest. Re-run on a
model upgrade:

    python3 scripts/gen_bundle_manifest.py <repo> <revision> [-o src/recommend/bundle_manifest.rs]

Example:
    python3 scripts/gen_bundle_manifest.py nchapman/tacet-recommender-0.8.4 \
        77bd184ef897928ef09316694ea6f0c0ca73dad3
"""

import argparse
import hashlib
import json
import os
import tempfile
import urllib.request
from pathlib import PurePosixPath

HF = "https://huggingface.co"
VARIANTS = [("MINI", "mini"), ("LITE", "lite"), ("FULL", "full")]
DEFAULT_OUT = "src/recommend/bundle_manifest.rs"


def get_json(url):
    with urllib.request.urlopen(url, timeout=60) as r:
        return json.load(r)


def sha256_url(url):
    h = hashlib.sha256()
    with urllib.request.urlopen(url, timeout=120) as r:
        for chunk in iter(lambda: r.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def safe_rel(rel):
    # Mirror bundle::validate_rel_path: reject absolute paths and parent-dir components so a
    # hostile or malformed source tree cannot escape the bundle directory.
    p = PurePosixPath(rel)
    if p.is_absolute() or ".." in p.parts:
        raise SystemExit(f"refusing unsafe bundle path: {rel}")
    return rel


def variant_files(repo, revision, subdir):
    tree = get_json(f"{HF}/api/models/{repo}/tree/{revision}/{subdir}/model?recursive=true")
    out = []
    for f in tree:
        if f.get("type") != "file":
            continue
        rel = safe_rel("model/" + f["path"].split("model/", 1)[1])
        size = f.get("size", 0)
        lfs = f.get("lfs") or {}
        sha = lfs.get("oid")
        if not sha:
            url = f"{HF}/{repo}/resolve/{revision}/{subdir}/{rel}"
            sha = sha256_url(url)
        out.append((rel, size, sha))
    out.sort(key=lambda x: x[0])
    return out


def atomic_write(path, text):
    directory = os.path.dirname(os.path.abspath(path))
    fd, tmp = tempfile.mkstemp(dir=directory, suffix=".tmp")
    try:
        with os.fdopen(fd, "w") as f:
            f.write(text)
        os.replace(tmp, path)
    except BaseException:
        os.unlink(tmp)
        raise


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("repo")
    ap.add_argument("revision")
    ap.add_argument("-o", "--output", default=DEFAULT_OUT)
    args = ap.parse_args()
    repo, revision = args.repo, args.revision

    lines = [
        "//! Pinned Hugging Face commit and SHA-256 file manifests for `tacet-rec` model bundles.",
        "//!",
        f"//! Generated from `{repo}` at immutable commit `{revision}`.",
        "//! Regenerate with `scripts/gen_bundle_manifest.py <repo> <revision>`.",
        "",
        f'pub const HF_REPO: &str = "{repo}";',
        f'pub const HF_REVISION: &str = "{revision}";',
        "",
        "#[derive(Debug, Clone, Copy)]",
        "pub struct BundleFileSpec {",
        "    pub rel_path: &'static str,",
        "    pub size: u64,",
        "    pub sha256: &'static str,",
        "}",
    ]
    mini_manifest = None
    for const, name in VARIANTS:
        # Bundle subdirs carry the repo's trailing version token, e.g. `0.8.4-mini`
        # (current scheme) or `v8.3-mini` (legacy repos).
        version = repo.rsplit("-", 1)[-1]
        subdir = f"{version}-{name}"
        files = variant_files(repo, revision, subdir)
        if name == "mini":
            mini_manifest = {
                "repo": repo,
                "revision": revision,
                "subdir": subdir,
                "stamp_file": ".verified-rev",
                "files": [
                    {"rel_path": rel, "size": size, "sha256": sha}
                    for rel, size, sha in files
                ],
            }
        lines.append("")
        lines.append(f"pub const {const}_FILES: &[BundleFileSpec] = &[")
        for rel, size, sha in files:
            lines.append("    BundleFileSpec {")
            lines.append(f'        rel_path: "{rel}",')
            lines.append(f"        size: {size},")
            lines.append(f'        sha256: "{sha}",')
            lines.append("    },")
        lines.append("];")

    # All network work succeeded; write both artifacts atomically.
    atomic_write(args.output, "\n".join(lines) + "\n")
    atomic_write("docker/model-manifest.json", json.dumps(mini_manifest, indent=2) + "\n")
    print(f"wrote {args.output} and docker/model-manifest.json")


if __name__ == "__main__":
    main()
