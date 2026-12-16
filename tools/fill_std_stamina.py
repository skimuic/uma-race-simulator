#!/usr/bin/env python3
"""Fill a standardized-stats config's stamina table from `draft5v5 std-stamina` output.

usage: fill_std_stamina.py CONFIG STD_STAMINA_CSV [--cap N]

Writes CONFIG in place: stat_override.stamina[course_set_id][style] = solved stamina, or solver.max when the cell was
unsolved. With --cap, every value above N becomes N (the solver searches upward from min, so this equals a solve with
max = N) and solver.max is set to N. Prints the cells at the cap.
"""
import argparse
import csv
import json


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("config")
    ap.add_argument("csv")
    ap.add_argument("--cap", type=int)
    a = ap.parse_args()
    cfg = json.load(open(a.config))
    o = cfg["stat_override"]
    sv = o["solver"]
    if a.cap is not None:
        if not sv["min"] <= a.cap <= sv["max"]:
            raise SystemExit(f"cap {a.cap} outside solver range {sv['min']}..{sv['max']}")
        sv["max"] = a.cap
    rows = list(csv.DictReader(l for l in open(a.csv) if not l.startswith("#")))
    table = {}
    capped = []
    for r in rows:
        v = int(r["stamina"]) if r["solved"] == "true" else sv["max"]
        if v >= sv["max"] and (r["solved"] != "true" or a.cap is not None and int(r["stamina"]) > a.cap):
            capped.append((r["map"], r["style"], r["stamina"], r["share"]))
        v = min(v, sv["max"])
        table.setdefault(r["course_set_id"], {})[r["style"]] = v
    want = {str(m["course_set_id"]) for m in cfg["maps"]}
    if set(table) != want:
        raise SystemExit("csv courses do not match the config's maps")
    o["stamina"] = {k: table[k] for k in sorted(table, key=int)}
    json.dump(cfg, open(a.config, "w"), indent=2)
    open(a.config, "a").write("\n")
    print(f"{len(rows)} cells, {len(capped)} at the cap ({sv['max']}):")
    for c in capped:
        print("  %s %s (uncapped solve %s, share there %s)" % c)


if __name__ == "__main__":
    main()
