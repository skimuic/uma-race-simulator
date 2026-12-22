#!/usr/bin/env python3
"""Paired MAIN P1 comparison of the equal-build v6 and v7 runs (DESIGN §6.16, exploratory). Standard library only.

Usage:
    python3 -I tools/compare_inherits.py --base V6_EQ_DIR --runs NAME=DIR [NAME=DIR ...] [--delta 0.05] [--out FILE]

All runs share seeds, so each statistic is differenced block by block. Excess E = theta_R - theta_k for the run's
strongest comparator group k (largest theta_k), as in analyze_study.py. Each group's focal roles come from the run's
own selection.json; groups whose selected roles differ between base and run are listed. Reported per run: theta_R, E,
E(run) - E(base) with a normal 95% interval (k held fixed), and whether that interval lies inside +/- delta. No
registered verdict uses this output.
"""
import argparse
import importlib.util
import json
import math
import os
import statistics

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("analyze_study", os.path.join(HERE, "analyze_study.py"))
AS = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(AS)


def ci(xs):
    m, h = statistics.fmean(xs), 1.96 * statistics.stdev(xs) / math.sqrt(len(xs))
    return [m, m - h, m + h]


def load(d, weight):
    m = AS.Meta(d, "MAIN", weight)
    r = m.p1["runaway"]
    k = max((g for g in m.p1 if g != "runaway"), key=lambda g: statistics.fmean(m.p1[g]))
    return m, k, r, [a - b for a, b in zip(r, m.p1[k])]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base", required=True)
    ap.add_argument("--runs", nargs="+", required=True)
    ap.add_argument("--missing-weight", type=float, default=None)
    ap.add_argument("--delta", type=float, default=0.05)
    ap.add_argument("--out")
    a = ap.parse_args()
    b, bk, br, be = load(a.base, a.missing_weight)
    rep = {"base": {"dir": a.base, "comparator": bk, "theta_runaway": ci(br), "excess": ci(be)}, "runs": {}}
    print(f"base: theta_R {ci(br)[0]:+.3f}, excess vs {bk} {ci(be)[0]:+.3f}")
    for spec in a.runs:
        name, d = spec.split("=", 1)
        m, k, r, e = load(d, a.missing_weight)
        if (m.maps, m.blocks, m.w) != (b.maps, b.blocks, b.w):
            raise SystemExit(f"{name}: maps, blocks or weights differ from the base run, so nothing can be paired")
        dr, de = ci([x - y for x, y in zip(r, br)]), ci([x - y for x, y in zip(e, be)])
        gb = {g["name"]: g for g in b.sel["groups"]}
        moved = [g["name"] for g in m.sel["groups"] if g != gb.get(g["name"])]
        rep["runs"][name] = {
            "dir": d, "comparator": k, "theta_runaway": ci(r), "excess": ci(e), "theta_change": dr,
            "excess_change": de, "excess_change_inside_delta": -a.delta < de[1] and de[2] < a.delta,
            "groups_with_other_roles": moved,
        }
        print(f"{name}: theta_R {ci(r)[0]:+.3f}, excess vs {k} {ci(e)[0]:+.3f}; change in excess {de[0]:+.3f} "
              f"[{de[1]:+.3f}, {de[2]:+.3f}]; groups with other roles: {', '.join(moved) or 'none'}")
    if a.out:
        with open(a.out, "w", encoding="utf-8") as fh:
            json.dump(rep, fh, indent=1)


if __name__ == "__main__":
    main()
