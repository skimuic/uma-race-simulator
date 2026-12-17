#!/usr/bin/env python3
"""Snapshot of each roster outfit's own skill lists from GameTora's public data (equal-build arm, Sean 2026-12-17).

Usage (run with -I; the downloads are untrusted data):
    python3 -I tools/gametora_snapshot.py RAW_DIR OUT.json [--drafter-umas FILE ...]

RAW_DIR holds the files GameTora's site loads, fetched as
    https://gametora.com/data/manifests/umamusume.json                      -> manifest.json
    https://gametora.com/data/umamusume/character-cards.<hash>.json        -> character-cards.json
    https://gametora.com/data/umamusume/evolutions.<hash>.json             -> evolutions.json
(<hash> = the manifest's value for that key). OUT keeps, per outfit in the given rosters: the unique skill(s), the
starting skills (skills_innate), the Global awakening skills (skills_awakening_en, else skills_awakening), the
career-event skills, and the Global evolutions (old -> new; servers contains "en"). SHA-256 of each raw file is
recorded so the snapshot can be checked against a later download.
"""
import argparse
import hashlib
import json
import os


def sha(p):
    return hashlib.sha256(open(p, "rb").read()).hexdigest()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("raw")
    ap.add_argument("out")
    ap.add_argument("--drafter-umas", nargs="+",
                    default=["configs/draft5v5/drafter_umas.json", "configs/draft5v5/drafter_umas_then.json"])
    ap.add_argument("--fetched", default="2026-12-17")
    a = ap.parse_args()
    files = {k: os.path.join(a.raw, k + ".json") for k in ("manifest", "character-cards", "evolutions")}
    man = json.load(open(files["manifest"], encoding="utf-8"))
    cards = {c["card_id"]: c for c in json.load(open(files["character-cards"], encoding="utf-8"))}
    evo = {e["card_id"]: e["evolutions"] for e in json.load(open(files["evolutions"], encoding="utf-8"))
           if "card_id" in e}
    want = sorted({int(o["id"]) for f in a.drafter_umas for o in json.load(open(f, encoding="utf-8"))})
    out, missing = {}, []
    for cid in want:
        c = cards.get(cid)
        if c is None:
            missing.append(cid)
            continue
        out[str(cid)] = {
            "name": c["name_en"],
            "title": c.get("title_en_gl") or c.get("title"),
            "unique": c["skills_unique"],
            "starting": c["skills_innate"],
            "awakening": c.get("skills_awakening_en", c["skills_awakening"]),
            "event": c.get("skills_event", []),
            "evolutions": [[e["old"], e["new"]] for e in evo.get(cid, []) if "en" in e["servers"]],
        }
    doc = {
        "source": "GameTora public data (gametora.com/data/umamusume), fetched " + a.fetched,
        "manifest_hashes": {k: man[k] for k in ("character-cards", "evolutions")},
        "raw_sha256": {k: sha(p) for k, p in files.items()},
        "missing": missing,
        "cards": out,
    }
    json.dump(doc, open(a.out, "w", encoding="utf-8"), ensure_ascii=False, indent=1)
    print(f"{len(out)} outfits, missing {missing}")


if __name__ == "__main__":
    main()
