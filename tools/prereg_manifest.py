#!/usr/bin/env python3
"""Draft a pre-registration manifest (src/draft/cli.rs PreregManifest) for frozen configs.

Usage: python3 -I tools/prereg_manifest.py <tag> <design_repo> <design_commit> <engine_commit> <analysis_commit>
           <out.json> CONFIG [CONFIG ...] [--data-dir data]

Hashes match the harness: fnv1a64 of each config's bytes, and data_dir_manifest_fnv64 over every file under the data
directory (sorted relative paths, NUL, the file's fnv1a64 hex, newline). Write the result to prereg/<tag>.json only
when the author freezes the design; until then keep it as a .DRAFT.json, which the run guard never reads.
"""
import json
import os
import sys


def fnv(b):
    h = 0xcbf29ce484222325
    for x in b:
        h ^= x
        h = (h * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return h


def dir_hash(d):
    files = []
    for root, _, names in os.walk(d):
        for n in names:
            p = os.path.join(root, n)
            files.append((os.path.relpath(p, d).replace(os.sep, "/"), p))
    files.sort()
    acc = bytearray()
    for rel, p in files:
        acc += rel.encode() + b"\0" + f"{fnv(open(p, 'rb').read()):016x}".encode() + b"\n"
    return f"{fnv(bytes(acc)):016x}"


def main():
    args = sys.argv[1:]
    data = "data"
    if "--data-dir" in args:
        i = args.index("--data-dir")
        data = args[i + 1]
        del args[i:i + 2]
    tag, repo, dc, ec, ac, out, *cfgs = args
    m = {
        "tag": tag, "design_repo": repo, "design_commit": dc,
        "configs": {os.path.basename(c): f"{fnv(open(c, 'rb').read()):016x}" for c in cfgs},
        "engine_commit": ec, "data_manifest_fnv64": dir_hash(data), "allowed_overrides": [],
        "analysis_commit": ac,
    }
    json.dump(m, open(out, "w"), indent=1)
    print(json.dumps(m, indent=1))


if __name__ == "__main__":
    main()
