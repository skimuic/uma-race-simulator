#!/usr/bin/env python3
"""Standardized-stats arm vs logged builds (secondary, Sean 2026-12-16).

Usage: python3 -I tools/compare_std.py <logged_report.json> <std_report.json> <logged_study_dir> <std_study_dir>
           [--meta now] [--data data/master_sim.db] [--out compare.md]

Reports, per construct and comparator group, Runaway's paired excess (R - k, mean and simultaneous interval) under
logged builds and under standardized stats, and the change in the comparator's lead (logged - std excess: positive =
the comparator's lead over Runaway shrank under standardized stats). Each comparator member is listed with its count
of self HP-recovery skills (skill_data ability_type 9 with a positive value on target_type 1), from each study's
config.json roster. Both reports come from tools/analyze_study.py. The two arms use independent seeds, so a change is
read against both intervals; it is descriptive, not a registered test.
"""
import argparse
import json
import os
import sqlite3

CONSTRUCTS = ("P1", "P2", "P3", "P4", "P1m")


def recovery_skills(db):
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    cols = [r[1] for r in con.execute("pragma table_info(skill_data)")]
    rec = set()
    for row in con.execute("select * from skill_data"):
        d = dict(zip(cols, row))
        for i in (1, 2):
            for j in (1, 2, 3):
                if d.get(f"ability_type_{i}_{j}") == 9 and (d.get(f"float_ability_value_{i}_{j}") or 0) > 0 \
                        and d.get(f"target_type_{i}_{j}") == 1:
                    rec.add(d["id"])
    return rec


def members(study_dir, rec):
    cfg = json.load(open(os.path.join(study_dir, "config.json"), encoding="utf-8"))
    sel = json.load(open(os.path.join(study_dir, "selection.json"), encoding="utf-8"))
    by = {u["card_id"]: u for u in cfg["roster"]}
    out = {}
    for g in sel["groups"]:
        ms = []
        for m in g["members"]:
            u = by[m["card_id"]]
            b = u["builds"][m["style"]]
            n = sum(1 for s in b["skills"] if (s["id"] if isinstance(s, dict) else s) in rec)
            ms.append(f"{u['name']} ({m['style']}, {n} recovery)")
        out[g["name"]] = ms
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("logged")
    ap.add_argument("std")
    ap.add_argument("logged_dir")
    ap.add_argument("std_dir")
    ap.add_argument("--meta", default="now")
    ap.add_argument("--data", default="data/master_sim.db")
    ap.add_argument("--out")
    a = ap.parse_args()
    L = json.load(open(a.logged))["metas"][a.meta]["constructs"]
    S = json.load(open(a.std))["metas"][a.meta]["constructs"]
    rec = recovery_skills(a.data)
    lines = ["# Standardized stats vs logged builds", "",
             "Excess = Runaway minus comparator (mean [simultaneous interval]). Lead change = logged - std excess "
             "(positive: the comparator's lead over Runaway shrank with standardized stats).", ""]
    for c in CONSTRUCTS:
        lines += [f"## {c}", "", "| Comparator | Logged excess | Std excess | Lead change |", "|---|---|---|---|"]
        for k, e in L[c]["paired_excess_by_comparator"].items():
            s = S[c]["paired_excess_by_comparator"].get(k)
            f = lambda x: f"{x['mean']:+.3f} [{x['lower']:+.3f}, {x['upper']:+.3f}]"
            lines.append(f"| {k} | {f(e)} | {f(s) if s else '-'} | {(e['mean'] - s['mean']) if s else float('nan'):+.3f} |")
        lines += ["", f"Verdict: logged {L[c]['verdict']}, std {S[c]['verdict']}", ""]
    for lab, d in (("Logged", a.logged_dir), ("Standardized", a.std_dir)):
        lines += [f"## {lab} comparator members", ""]
        for g, ms in members(d, rec).items():
            lines.append(f"- {g}: " + "; ".join(ms))
        lines.append("")
    text = "\n".join(lines)
    if a.out:
        open(a.out, "w", encoding="utf-8").write(text + "\n")
    print(text)


if __name__ == "__main__":
    main()
