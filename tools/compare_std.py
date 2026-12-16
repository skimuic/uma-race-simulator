#!/usr/bin/env python3
"""Standardized-stats arm vs logged builds (secondary, Sean 2026-12-16).

Usage: python3 -I tools/compare_std.py <logged_report.json> <std_report.json> <logged_study_dir> <std_study_dir>
           [--meta now] [--data data/master_sim.db] [--out compare.md]

Reports, per construct and comparator group, Runaway's paired excess (R - k, mean and simultaneous interval) under
logged builds and under standardized stats, and the change in the comparator's lead (std - logged excess: positive =
the comparator's lead over Runaway shrank under standardized stats). Each comparator member is listed with its count
of self HP-recovery skills (skill_data ability_type 9 with a positive value on target_type 1), from each study's
config.json roster. Both reports come from tools/analyze_study.py. The two arms use independent seeds, so a change is
read against both intervals; it is descriptive, not a registered test.
"""
import argparse
import json
import os
import math
import sqlite3
from collections import defaultdict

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


def read_p1(path, courses):
    """{(course, block): {unit: team_f - team_r}} for the given courses."""
    out = defaultdict(dict)
    with open(path, encoding="utf-8") as f:
        rows = [l for l in f if not l.startswith("#")]
    head = rows[0].strip().split(",")
    ix = {h: i for i, h in enumerate(head)}
    for l in rows[1:]:
        r = l.strip().split(",")
        c = int(r[ix["course_set_id"]])
        if c in courses:
            out[(c, int(r[ix["block"]]))][r[ix["unit"]]] = float(r[ix["team_f"]]) - float(r[ix["team_r"]])
    return out


def recovery_off(std_dir):
    """Recovery-off check (Sean, 2026-12-16): Runaway P1 excess over each group on the long courses, with recovery
    on (p1_main.csv) and off (p1_main_norec.csv), paired on the same blocks; course-weighted with the study's course
    weights renormalized over these courses (equal if all zero). Mean and normal 95% half-width."""
    norec = os.path.join(std_dir, "p1_main_norec.csv")
    if not os.path.exists(norec):
        return []
    cfg = json.load(open(os.path.join(std_dir, "config.json"), encoding="utf-8"))
    courses = set(cfg["study"]["recovery_off_courses"])
    cw = {int(k): v for k, v in cfg["study"].get("course_weights", {}).items()}
    tot = sum(cw.get(c, 0) for c in courses)
    w = {c: (cw.get(c, 0) / tot if tot > 0 else 1 / len(courses)) for c in courses}
    on, off = read_p1(os.path.join(std_dir, "p1_main.csv"), courses), read_p1(norec, courses)
    groups = sorted({u for d in off.values() for u in d} - {"runaway"})
    lines = ["## Recovery-off check (P1, long courses)", "",
             f"Courses: {', '.join(map(str, sorted(courses)))}. Excess = Runaway lift minus the group's lift (team "
             "points, focal minus replacement), paired on blocks. Change (off - on) > 0: the comparator's lead over the Runaway shrinks without healing, i.e. that much of it came from recovery.", "",
             "| Group | Excess, recovery on | Excess, recovery off | Change (off - on) |", "|---|---|---|---|"]

    def est(src, g, sub=None):
        m = v = 0.0
        for c in courses:
            xs = [d["runaway"] - d[g] - (sub[k]["runaway"] - sub[k][g] if sub else 0)
                  for k, d in src.items() if k[0] == c and "runaway" in d and g in d
                  and (sub is None or k in sub)]
            if not xs or w[c] == 0:
                continue
            mu = sum(xs) / len(xs)
            var = sum((x - mu) ** 2 for x in xs) / max(1, len(xs) - 1)
            m += w[c] * mu
            v += w[c] ** 2 * var / len(xs)
        return m, 1.96 * math.sqrt(v)

    for g in groups:
        a, b, d = est(on, g), est(off, g), est(off, g, on)
        lines.append(f"| {g} | {a[0]:+.3f} ± {a[1]:.3f} | {b[0]:+.3f} ± {b[1]:.3f} | {d[0]:+.3f} ± {d[1]:.3f} |")
    return lines + [""]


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
             "Excess = Runaway minus comparator (mean [simultaneous interval]). Lead change = std - logged excess "
             "(positive: the comparator's lead over Runaway shrank with standardized stats).", ""]
    for c in CONSTRUCTS:
        lines += [f"## {c}", "", "| Comparator | Logged excess | Std excess | Lead change |", "|---|---|---|---|"]
        for k, e in L[c]["paired_excess_by_comparator"].items():
            s = S[c]["paired_excess_by_comparator"].get(k)
            f = lambda x: f"{x['mean']:+.3f} [{x['lower']:+.3f}, {x['upper']:+.3f}]"
            lines.append(f"| {k} | {f(e)} | {f(s) if s else '-'} | {(s['mean'] - e['mean']) if s else float('nan'):+.3f} |")
        lines += ["", f"Verdict: logged {L[c]['verdict']}, std {S[c]['verdict']}", ""]
    for lab, d in (("Logged", a.logged_dir), ("Standardized", a.std_dir)):
        lines += [f"## {lab} comparator members", ""]
        for g, ms in members(d, rec).items():
            lines.append(f"- {g}: " + "; ".join(ms))
        lines.append("")
    lines += recovery_off(a.std_dir)
    text = "\n".join(lines)
    if a.out:
        open(a.out, "w", encoding="utf-8").write(text + "\n")
    print(text)


if __name__ == "__main__":
    main()
