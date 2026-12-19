#!/usr/bin/env python3
"""Extend a frozen hold-out split to new logs without moving any old race (prereg-v6).

Usage:
    python3 -I tools/holdout_split_extend.py <old_split.json> <out_split.json> META=GM_OUT_DIR[:FROM..TO] [...]

GM_OUT_DIR is a tools/gm_templates.py output over the old and new logs together. Rule:
- A race already in the old split keeps its group and partition.
- A new race whose (meta, mode, date) group exists in the old split joins that group and its partition.
- New races on new dates form new groups. Within each (meta, mode) stratum the new groups alone are ranked by
  SHA256("runaway-holdout-v1|" + group_id), descending, and the top min(n-1, max(1, ceil(0.20 n))) go to the
  hold-out (the old rule applied to the new groups only; one new group stays in training).
The split depends only on group ids, never on race outcomes.
"""
import csv
import hashlib
import json
import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from holdout_split import SALT, SHARE, date_of, parse_arg  # noqa: E402


def main():
    if len(sys.argv) < 4:
        sys.exit(__doc__)
    old = json.load(open(sys.argv[1], encoding="utf-8"))
    groups = {g["id"]: dict(g, files=list(g["files"])) for g in old["groups"]}
    known = {f for g in old["groups"] for f in g["files"]}
    new_groups, added, dropped = {}, 0, 0
    for arg in sys.argv[3:]:
        meta, d, lo, hi = parse_arg(arg)
        for r in csv.DictReader(open(os.path.join(d, "gm_races.csv"), encoding="utf-8")):
            f = r["file"]
            if f in known:
                continue
            date = date_of(f)
            if (lo and date < lo) or (hi and date > hi):
                dropped += 1
                continue
            gid = f"{meta}|RoomMatch|{date}"
            if gid in groups:
                groups[gid]["files"].append(f)
            else:
                new_groups.setdefault(gid, {"id": gid, "meta": meta, "mode": "RoomMatch", "date": date,
                                            "files": [], "new_group": True})["files"].append(f)
            added += 1
    strata = {}
    for gid, g in new_groups.items():
        g["sha256"] = hashlib.sha256((SALT + gid).encode()).hexdigest()
        strata.setdefault((g["meta"], g["mode"]), []).append(gid)
    for gids in strata.values():
        n = len(gids)
        k = 0 if n == 1 else min(n - 1, max(1, math.ceil(SHARE * n)))
        for i, gid in enumerate(sorted(gids, key=lambda x: new_groups[x]["sha256"], reverse=True)):
            new_groups[gid]["partition"] = "holdout" if i < k else "train"
    groups.update(new_groups)
    summary = []
    for meta in sorted({g["meta"] for g in groups.values()}):
        gs = [g for g in groups.values() if g["meta"] == meta]
        summary.append({"meta": meta, "mode": "RoomMatch", "groups": len(gs),
                        "holdout_groups": sum(g["partition"] == "holdout" for g in gs),
                        "train_races": sum(len(g["files"]) for g in gs if g["partition"] == "train"),
                        "holdout_races": sum(len(g["files"]) for g in gs if g["partition"] == "holdout"),
                        "new_groups": sum(bool(g.get("new_group")) for g in gs)})
    out = {"rule": old["rule"] + "; extended (tools/holdout_split_extend.py): old races and dates keep their "
                                 "partition, new dates ranked among themselves by the same rule",
           "extends": os.path.basename(sys.argv[1]), "added_races": added,
           "dropped": {"outside_window": dropped},
           "strata": summary, "groups": sorted(groups.values(), key=lambda g: g["id"])}
    json.dump(out, open(sys.argv[2], "w", encoding="utf-8"), indent=0)
    for s in summary:
        print(s)


if __name__ == "__main__":
    main()
