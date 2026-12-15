#!/usr/bin/env python3
"""Course weights for the study from a Drafter stats snapshot (drafter-api.uma.guide /api/stats/umas?season=<id>).

Usage: python3 -I tools/map_weights.py <stats.json> <config.json> <out.json> [--basis picks|races]

The snapshot's trackEntries[].distanceBreakdown[] rows give ranked picks and ranked races per course
(track, surface, distance, variant). Each row is matched to one course_set_id of the config's map pool
by (track, surface, distance), then by inner/outer variant where a distance has more than one course.
Drafter's track key "ooi" is our "oi". Morioka dirt 2000 (11504) has no engine data, so its share is
written as missing_weight (the --missing-weight argument of tools/analyze_study.py) and left out of
course_weights. Courses with no ranked picks get weight 0. Weights are raw counts; the study and the
analysis normalise them.

  picks (primary, Sean 2026-12-15: "maps weighted by actual pick frequency"): rankedPicks
  races (sensitivity): rankedRaces (races actually run, tiebreaker wildcards included)
"""
import argparse
import hashlib
import json
import sys

TRACK_ALIAS = {"ooi": "oi"}
MISSING = {("morioka", "dirt", 2000): 11504}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("stats")
    ap.add_argument("config")
    ap.add_argument("out")
    ap.add_argument("--basis", choices=["picks", "races"], default="picks")
    a = ap.parse_args()
    raw = open(a.stats, "rb").read()
    stats = json.loads(raw)
    cfg = json.load(open(a.config, encoding="utf-8"))
    ours = {}
    for m in cfg["maps"]:
        p = m["name"].split("_")
        ours[m["name"]] = (p[0], p[1], int(p[2]), "_".join(p[3:]), m["course_set_id"])
    field = "rankedPicks" if a.basis == "picks" else "rankedRaces"
    weights = {m["course_set_id"]: 0 for m in cfg["maps"]}
    missing = 0
    seen = set()
    for t in stats["trackEntries"]:
        track = TRACK_ALIAS.get(t["trackKey"], t["trackKey"])
        for b in t["distanceBreakdown"]:
            key = (track, b["surface"].lower(), int(b["distance"]))
            if key in MISSING:
                missing += b[field]
                continue
            cand = [n for n, o in ours.items() if o[:3] == key]
            if len(cand) > 1:
                v = (b["variant"] or "").lower()
                cand = [n for n in cand if v and ours[n][3].startswith(v)]
            if len(cand) != 1:
                sys.exit(f"no unique course for {key} variant={b['variant']}: {cand}")
            cid = ours[cand[0]][4]
            if cid in seen:
                sys.exit(f"two Drafter rows map to {cid}")
            seen.add(cid)
            weights[cid] = b[field]
    total = sum(weights.values()) + missing
    out = {
        "source": "drafter-api.uma.guide /api/stats/umas (ranked)",
        "snapshot_sha256": hashlib.sha256(raw).hexdigest(),
        "ranked_matches": stats["summary"]["rankedMatchesIncluded"],
        "basis": field,
        "total": total,
        "missing_weight": missing / total,
        "courses_with_zero": sorted(c for c, w in weights.items() if w == 0),
        "course_weights": {str(c): w for c, w in sorted(weights.items())},
    }
    with open(a.out, "w", encoding="utf-8") as fh:
        json.dump(out, fh, indent=1)
        fh.write("\n")
    print(f"{a.out}: {len(weights)} courses, total {total}, missing_weight {missing / total:.4f}, "
          f"{len(out['courses_with_zero'])} at 0")


if __name__ == "__main__":
    main()
