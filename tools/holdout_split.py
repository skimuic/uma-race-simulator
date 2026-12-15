#!/usr/bin/env python3
"""Training / hold-out split of saved race logs (A6b S-34, D1 rule).

Usage:
    python3 -I tools/holdout_split.py <out_manifest.json> META=GM_OUT_DIR[:FROM..TO] [META=GM_OUT_DIR ...]
e.g.  holdout_split.py split.json then=gl_out:20260722..20261130 now=gm_out:20261201..
GM_OUT_DIR is a gm_templates.py output folder (gm_races.csv is already deduplicated, 10-runner races only).

Rule (reviews/D1-freeze-decisions-chatgpt.md S-34):
- Races come deduplicated from gm_templates.py. Keep races whose date is inside the meta's window.
- The logs carry no session or match id, so a group is (meta, mode, UTC date). Every saved log so far is a
  RoomMatch (raceType), so mode = RoomMatch.
- Within each (meta, mode) stratum, rank groups by SHA256("runaway-holdout-v1|" + group_id), descending, and put
  the top min(n-1, max(1, ceil(0.20 n))) groups in the hold-out. A stratum with one group stays in training and is
  marked as having no hold-out.
The split depends only on group ids, never on race outcomes.
"""
import csv
import hashlib
import json
import math
import os
import sys

SALT = "runaway-holdout-v1|"
SHARE = 0.20


def parse_arg(s):
    meta, rest = s.split("=", 1)
    lo = hi = None
    if ":" in rest and ".." in rest.rsplit(":", 1)[1]:
        rest, win = rest.rsplit(":", 1)
        lo, hi = win.split("..")
    return meta, rest, lo or None, hi or None


def date_of(fname):
    return os.path.splitext(fname)[0].rsplit("-", 1)[1][:8]


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    out = sys.argv[1]
    groups = {}
    dropped = {"outside_window": 0}
    for arg in sys.argv[2:]:
        meta, d, lo, hi = parse_arg(arg)
        with open(os.path.join(d, "gm_races.csv"), encoding="utf-8") as fh:
            for r in csv.DictReader(fh):
                date = r["date"]
                if (lo and date < lo) or (hi and date > hi):
                    dropped["outside_window"] += 1
                    continue
                mode = "RoomMatch"
                gid = f"{meta}|{mode}|{date}"
                g = groups.setdefault(gid, {"meta": meta, "mode": mode, "date": date, "files": []})
                g["files"].append(r["file"])
    strata = {}
    for gid, g in groups.items():
        strata.setdefault((g["meta"], g["mode"]), []).append(gid)
    summary = []
    for (meta, mode), gids in sorted(strata.items()):
        ranked = sorted(gids, key=lambda g: hashlib.sha256((SALT + g).encode()).hexdigest(), reverse=True)
        n = len(ranked)
        k = min(n - 1, max(1, math.ceil(SHARE * n))) if n >= 2 else 0
        for i, gid in enumerate(ranked):
            groups[gid]["partition"] = "holdout" if i < k else "train"
            groups[gid]["sha256"] = hashlib.sha256((SALT + gid).encode()).hexdigest()
        races = lambda p: sum(len(groups[g]["files"]) for g in gids if groups[g]["partition"] == p)
        summary.append({"meta": meta, "mode": mode, "groups": n, "holdout_groups": k,
                        "train_races": races("train"), "holdout_races": races("holdout"),
                        "holdout_available": k > 0})
    manifest = {
        "rule": "D1 S-34: group = (meta, mode, UTC date); SHA256('runaway-holdout-v1|'+group_id) descending; "
                "holdout = min(n-1, max(1, ceil(0.20 n))) groups per (meta, mode)",
        "dropped": dropped,
        "strata": summary,
        "groups": [dict(id=gid, **{k: v for k, v in g.items()}) for gid, g in sorted(groups.items())],
    }
    with open(out, "w", encoding="utf-8") as fh:
        json.dump(manifest, fh, indent=1)
        fh.write("\n")
    for s in summary:
        print(s)
    print("dropped", dropped)


if __name__ == "__main__":
    main()
