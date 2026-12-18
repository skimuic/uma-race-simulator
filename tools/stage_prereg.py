#!/usr/bin/env python3
"""Stage every config of a prereg manifest into one flat folder, as the run guard expects.

Usage: python3 -I tools/stage_prereg.py prereg/<tag>.json OUT_DIR [--search configs/draft5v5]

The `--prereg-tag` guard (src/bin/draft5v5.rs design_tag) looks for every manifest config beside the config being
run. prereg-v5 spans configs/draft5v5/ and configs/draft5v5/bootstrap/, so runs use a staged folder: each manifest
file name is found once under --search, copied to OUT_DIR, and its fnv1a64 is checked against the manifest. Run
every prereg-v5 config from OUT_DIR (e.g. `draft5v5 study OUT_DIR/study_now_bs01.json --prereg-tag prereg-v5`).
"""
import argparse
import json
import os
import shutil
import sys


def fnv(b):
    h = 0xcbf29ce484222325
    for x in b:
        h ^= x
        h = (h * 0x100000001b3) & 0xFFFFFFFFFFFFFFFF
    return f"{h:016x}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("manifest")
    ap.add_argument("out_dir")
    ap.add_argument("--search", default=os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "configs", "draft5v5"))
    a = ap.parse_args()
    m = json.load(open(a.manifest, encoding="utf-8"))
    found = {}
    for root, _, files in os.walk(a.search):
        for f in files:
            if f in m["configs"]:
                if f in found:
                    sys.exit(f"{f} found twice: {found[f]} and {os.path.join(root, f)}")
                found[f] = os.path.join(root, f)
    missing = sorted(set(m["configs"]) - set(found))
    if missing:
        sys.exit(f"not found under {a.search}: {missing}")
    os.makedirs(a.out_dir, exist_ok=True)
    for f, want in sorted(m["configs"].items()):
        b = open(found[f], "rb").read()
        if fnv(b) != want:
            sys.exit(f"{found[f]}: fnv {fnv(b)} != manifest {want}")
        shutil.copyfile(found[f], os.path.join(a.out_dir, f))
    print(f"staged {len(found)} configs of {m['tag']} into {a.out_dir}")


if __name__ == "__main__":
    main()
