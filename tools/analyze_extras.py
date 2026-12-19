#!/usr/bin/env python3
"""Secondary analyses registered in DESIGN §6.13 (prereg-v4, 2026-12-18). Primary verdicts stay in analyze_study.py.

Usage:
    python3 -I tools/analyze_extras.py --now NOW_DIR [--then THEN_DIR] [--method eb] [--alpha 0.05]
        [--missing-weight W] [--missing-weight-now W] [--missing-weight-then W] [--roles-dir configs/draft5v5/roles] [--roles-variant representative]
        [--out extras.json] [--md extras.md]

Outputs, per meta (same family size M and interval method as analyze_study.py):
  margin      practical-margin verdicts: within (delta) if the excess upper bound <= delta, outside (delta) if the
              lower bound > delta (P1/P4 0.05 team pts/race, P1m 0.01, P2 0.005 flips per rerun, P3 0.02, course 0.05).
  spread      change in the variance of team A points per race, focal minus replacement. Per block
              Y_i = sum_c w_c [(f_ci - mean f_c)^2 - (r_ci - mean r_c)^2]; normal interval with z_{1-alpha/(2M)}
              (influence-function form of the variance difference); paired excess vs each comparator on shared blocks.
  per_outfit  Runaway P1 split by each row's focal outfit (ties are broken per block), weights renormalised by the
              outfit's expected course weight.
  worst7      P1 excess on a 7-course bundle found by local search to maximise the aggregate point excess
              (min over comparators of the course-mean excess; heuristic, chosen on the same data), equal weights.
  replacement VALUE_1 team value (k = 0) of the replacement vs its MAIN mean team points, per (course, unit).
  support     Runaway role support counts from the role manifests.
  p3_team     P3 from p3_main_team.csv (the team-points drafter, DESIGN §6.14), when present; same rule as P3.
Standard library only.
"""
import argparse
import collections
import csv
import importlib.util
import json
import math
import os
import statistics

HERE = os.path.dirname(os.path.abspath(__file__))
_spec = importlib.util.spec_from_file_location("analyze_study", os.path.join(HERE, "analyze_study.py"))
AS = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(AS)

DELTA = {"P1": 0.05, "P1m": 0.01, "P2": 0.005, "P3": 0.02, "P4": 0.05}
DELTA_COURSE = 0.05


def classify_delta(iv, d):
    if iv is None:
        return "inconclusive"
    if iv[0] > d:
        return "outside"
    if iv[1] <= d:
        return "within"
    return "inconclusive"


def agg(vs):
    return AS.aggregate_abs(vs)


def load_p1(path):
    """unit -> course -> {block: (f, r, focal, replacement)}"""
    out = collections.defaultdict(lambda: collections.defaultdict(dict))
    for r in AS.rows(path):
        out[r["unit"]][int(r["course_set_id"])][int(r["block"])] = (
            int(r["team_f"]), int(r["team_r"]), r["focal"], r["replacement"])
    return out


def normal_iv(xs, z):
    n = len(xs)
    if n < 2:
        return None
    m = sum(xs) / n
    h = z * statistics.stdev(xs) / math.sqrt(n)
    return {"n": n, "mean": m, "lower": m - h, "upper": m + h, "half_width": h}


def excess_of(per):
    ivs = [v for v in per.values() if v]
    if not ivs or len(ivs) != len(per):
        return None
    return [min(v["lower"] for v in ivs), min(v["upper"] for v in ivs)]


def extras(meta, fam, name, p1raw, value_csv, support):
    out = {"meta": name}
    comps = [g for g in meta.groups if g != "runaway"]
    # Margin verdicts, on the primary intervals.
    prim = AS.analyse(meta, fam, name)
    mv = {}
    for cn, v in prim["constructs"].items():
        mv[cn] = {"excess": v["excess_full_pool"], "verdict_primary": v["verdict"],
                  "delta": DELTA[cn], "verdict_delta": classify_delta(v["excess_full_pool"], DELTA[cn])}
    cv = {c: classify_delta(v["excess"], DELTA_COURSE) for c, v in prim["course_safeguards"].items()}
    cc = collections.Counter(cv.values())
    allv = [mv[c]["verdict_delta"] for c in mv] + list(cv.values())
    out["margin"] = {"constructs": mv, "courses_delta": dict(cc),
                     "c_abs_delta": agg(allv + (["inconclusive"] if meta.n_unevaluated > 0 else []))}
    blocks = meta.blocks
    z = AS.norm_ppf(1 - fam.alpha / (2 * fam.m))
    # Spread.
    ys = {}
    for u, courses in p1raw.items():
        y = [0.0] * len(blocks)
        for c, bl in courses.items():
            f = [bl[i][0] for i in blocks]
            r = [bl[i][1] for i in blocks]
            mf, mr = sum(f) / len(f), sum(r) / len(r)
            w = meta.w[c]
            for j in range(len(blocks)):
                y[j] += w * ((f[j] - mf) ** 2 - (r[j] - mr) ** 2)
        ys[u] = y
    sp = {"by_unit": {u: normal_iv(y, z) for u, y in ys.items()}}
    per = {k: normal_iv([a - b for a, b in zip(ys["runaway"], ys[k])], z) for k in comps if k in ys}
    sp["runaway_excess_by_comparator"] = per
    sp["runaway_excess"] = excess_of(per)
    out["spread"] = sp
    # Per outfit, by each row's actual focal role (VALUE_1 ties are broken per block). For outfit o and block i,
    # X_i = sum over courses where o is focal in block i of w_c * d_ci / W_o, with W_o = sum_c w_c * share_c(o).
    rr = p1raw["runaway"]
    share = collections.defaultdict(dict)
    for c, bl in rr.items():
        cnt = collections.Counter(v[2] for v in bl.values())
        for o, n in cnt.items():
            share[o][c] = n / len(bl)
    po = {}
    for o in sorted(share):
        cs = sorted(share[o])
        W = sum(meta.w[c] * share[o][c] for c in cs)
        if W <= 0:
            po[o] = {"courses": len(cs), "weight": 0.0}
            continue

        def x(u):
            return [sum(meta.w[c] * (p1raw[u][c][i][0] - p1raw[u][c][i][1]) for c in cs if rr[c][i][2] == o) / W
                    for i in blocks]

        # Range of the normalised statistic: a block can put all of sum_{c in cs} w_c on this outfit.
        scale = sum(meta.w[c] for c in cs) / W
        xr = x("runaway")
        perk = {k: fam.interval([a - b for a, b in zip(xr, x(k))], 2 * AS.W_THETA["P1"] * scale) for k in comps}
        exc = excess_of(perk)
        po[o] = {"courses": len(cs), "mixed_courses": sum(share[o][c] < 1 for c in cs),
                 "pool_weight": W / (1 - meta.w_missing),
                 "range_scale": scale, "theta": fam.interval(xr, AS.W_THETA["P1"] * scale), "excess_by_comparator": perk, "excess": exc,
                 "verdict": AS.classify_abs(exc), "verdict_delta": classify_delta(exc, DELTA["P1"])}
    out["per_outfit"] = po
    # Worst 7 courses.
    # Mean excess per (comparator, course); the bundle maximises the aggregate objective
    # min_k mean_{c in S} m[k][c] by local search (start: the 7 best per-course estimates, then single swaps until
    # none improves). A heuristic search, not a guaranteed optimum.
    m = {k: {} for k in comps}
    for c in rr:
        d_r = [rr[c][i][0] - rr[c][i][1] for i in blocks]
        for k in comps:
            m[k][c] = sum(a - (p1raw[k][c][i][0] - p1raw[k][c][i][1]) for a, i in zip(d_r, blocks)) / len(blocks)
    est = {c: min(m[k][c] for k in comps) for c in rr}

    def obj(S):
        return min(sum(m[k][c] for c in S) / len(S) for k in comps)

    top = sorted(est, key=lambda c: -est[c])[:7]
    cur, improved = obj(top), True
    while improved:
        improved = False
        for i in range(len(top)):
            for c in rr:
                if c in top:
                    continue
                cand = top[:i] + [c] + top[i + 1:]
                v = obj(cand)
                if v > cur + 1e-12:
                    top, cur, improved = cand, v, True
    top = sorted(top)
    perk = {}
    for k in comps:
        e = [sum((rr[c][i][0] - rr[c][i][1]) - (p1raw[k][c][i][0] - p1raw[k][c][i][1]) for c in top) / len(top)
             for i in blocks]
        perk[k] = fam.interval(e, 2 * AS.W_THETA["P1"])
    exc = excess_of(perk)
    out["worst7"] = {"courses": top, "objective": cur, "point_excess": {c: est[c] for c in top}, "excess_by_comparator": perk,
                     "excess": exc, "verdict": AS.classify_abs(exc), "verdict_delta": classify_delta(exc, DELTA["P1"])}
    # Replacement check.
    pred = {}
    if value_csv and os.path.exists(value_csv):
        for r in AS.rows(value_csv):
            if r["other_runaways"] == "0":
                pred[(int(r["course_set_id"]), f'{r["card_id"]}:{r["style"]}')] = float(r["mean_team_points"])
    pairs = collections.defaultdict(list)
    for u, courses in p1raw.items():
        for c, bl in courses.items():
            obs = collections.defaultdict(list)
            for v in bl.values():
                obs[v[3]].append(v[1])
            for rep, xs in obs.items():
                if (c, rep) in pred and len(xs) >= 100:
                    pairs[u].append((pred[(c, rep)], sum(xs) / len(xs), len(xs)))
    rc = {}
    for u, ps in pairs.items():
        p = [a for a, _, _ in ps]
        o = [b for _, b, _ in ps]
        rc[u] = {"cells": len(ps), "mean_pred": sum(p) / len(p), "mean_obs": sum(o) / len(o),
                 "mean_gap_obs_minus_pred": sum(b - a for a, b in zip(p, o)) / len(p),
                 "corr": (statistics.correlation(p, o)
                          if len(ps) > 2 and len(set(p)) > 1 and len(set(o)) > 1 else None)}
    out["replacement"] = rc
    out["support"] = support
    # P3 with the team-points drafter (DESIGN §6.14), if the p3team stage was run.
    p3t = os.path.join(meta.d, "p3_main_team.csv")
    if os.path.exists(p3t):
        per = collections.defaultdict(lambda: collections.Counter())
        steps = collections.Counter()
        for r in AS.rows(p3t):
            steps[r["draft"]] += 1
            for g in meta.groups:
                per[r["draft"]][g] += int(r[f"changed_{g}"])
        st = {g: [per[d][g] / steps[d] for d in sorted(per, key=int)] for g in meta.groups}
        rr3 = st["runaway"]
        perk = {k: fam.interval([a - b for a, b in zip(rr3, st[k])], 2 * AS.W_THETA["P3"]) for k in comps}
        exc = excess_of(perk)
        out["p3_team"] = {"theta_runaway": fam.interval(rr3, AS.W_THETA["P3"]),
                          "mean_changed": {g: sum(v) / len(v) for g, v in st.items()},
                          "excess_by_comparator": perk, "excess": exc, "verdict": AS.classify_abs(exc),
                          "verdict_delta": classify_delta(exc, DELTA["P3"])}
    return out


def support_counts(roles_dir, meta_name, variant):
    p = os.path.join(roles_dir, f"{meta_name}_{variant}_support.json")
    if not os.path.exists(p):
        return None
    d = json.load(open(p, encoding="utf-8"))
    keys = ("outfit_id", "raw_runner_records", "distinct_training_builds", "distinct_session_groups",
            "holdout_records", "support_classification", "template_source")
    return [{k: e.get(k) for k in keys} for e in d["roles"] if e.get("running_style") == "runaway"]


def fiv(e):
    return "n/a" if not e else f"[{e[0]:.3f}, {e[1]:.3f}]"


def fnum(x, f=".3f"):
    return "n/a" if x is None else format(x, f)


def md(rep):
    L = [f"# Secondary analyses (DESIGN §6.13), {rep['method']}, M = {rep['family_size_M']}", ""]
    for name, x in rep["metas"].items():
        L += [f"## {name}", "", "| Construct | Excess | Primary | Margin δ | Verdict (δ) |", "|---|---|---|---|---|"]
        for cn, v in x["margin"]["constructs"].items():
            L.append(f"| {cn} | {fiv(v['excess'])} | {v['verdict_primary']} | {v['delta']} | {v['verdict_delta']} |")
        L += ["", f"Courses (δ {DELTA_COURSE}): {x['margin']['courses_delta']}. C-Abs (δ): {x['margin']['c_abs_delta']}.", ""]
        sp = x["spread"]
        L.append("Spread (variance of team points per race, focal minus replacement):")
        for u, iv in sp["by_unit"].items():
            if iv:
                L.append(f"- {u}: {iv['mean']:.3f} [{iv['lower']:.3f}, {iv['upper']:.3f}]")
        L.append(f"- Runaway excess over the strongest comparator: {fiv(sp['runaway_excess'])}")
        L += ["", "| Runaway outfit (focal) | Courses | Pool weight | P1 excess | Verdict | Verdict (δ) |", "|---|---|---|---|---|---|"]
        for o, v in x["per_outfit"].items():
            if "excess" in v:
                L.append(f"| {o} | {v['courses']} | {v['pool_weight']:.3f} | {fiv(v['excess'])} | {v['verdict']} | {v['verdict_delta']} |")
            else:
                L.append(f"| {o} | {v['courses']} | 0 | n/a | n/a | n/a |")
        w = x["worst7"]
        L += ["", f"Worst 7 courses {w['courses']}: excess {fiv(w['excess'])}, {w['verdict']} / (δ) {w['verdict_delta']}.", ""]
        L.append("Replacement check (VALUE_1 predicted vs MAIN observed team points):")
        for u, v in x["replacement"].items():
            L.append(f"- {u}: {v['cells']} cells, gap {fnum(v['mean_gap_obs_minus_pred'], '+.3f')}, corr {fnum(v['corr'])}")
        if x.get("p3_team"):
            t = x["p3_team"]
            L += ["", f"P3 with the team-points drafter: excess {fiv(t['excess'])}, {t['verdict']} / (δ) {t['verdict_delta']}; "
                  "share of pre-bans changed: " + ", ".join(f"{g} {v:.3f}" for g, v in t["mean_changed"].items())]
        if x["support"]:
            L += ["", "Runaway role support: " + "; ".join(
                f"{s['outfit_id']}: {s['distinct_training_builds']} builds / {s['raw_runner_records']} records ({s['support_classification']})"
                for s in x["support"])]
        L.append("")
    return "\n".join(L)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--now", required=True)
    ap.add_argument("--then")
    ap.add_argument("--domain", default="MAIN")
    ap.add_argument("--method", choices=("eb", "hoeffding", "normal"), default="eb")
    ap.add_argument("--alpha", type=float, default=0.05)
    ap.add_argument("--missing-weight", type=float, default=None,
                    help="11504 share; default derived from the config (see analyze_study.resolve_missing_weight)")
    ap.add_argument("--missing-weight-now", type=float, help="Now-meta 11504 share (default --missing-weight)")
    ap.add_argument("--missing-weight-then", type=float, help="Then-meta 11504 share (default --missing-weight)")
    ap.add_argument("--roles-dir", default=os.path.join(HERE, "..", "configs", "draft5v5", "roles"))
    ap.add_argument("--roles-variant", default="representative")
    ap.add_argument("--out")
    ap.add_argument("--md")
    a = ap.parse_args()
    dirs = [("now", a.now)] + ([("then", a.then)] if a.then else [])
    mw = {"now": a.missing_weight if a.missing_weight_now is None else a.missing_weight_now,
          "then": a.missing_weight if a.missing_weight_then is None else a.missing_weight_then}
    metas = [(n, d, AS.Meta(d, a.domain, mw[n])) for n, d in dirs]
    fam = AS.Family(a.method, a.alpha, AS.family_size([m for _, _, m in metas]))
    rep = {"method": a.method, "alpha": a.alpha, "family_size_M": fam.m, "deltas": DELTA, "delta_course": DELTA_COURSE,
           "metas": {}}
    for n, d, m in metas:
        p1raw = load_p1(os.path.join(d, f"p1_{a.domain.lower()}.csv"))
        rep["metas"][n] = extras(m, fam, n, p1raw, os.path.join(d, "value_rep0.csv"),
                                 support_counts(a.roles_dir, n, a.roles_variant))
    s = json.dumps(rep, indent=1)
    if a.out:
        open(a.out, "w", encoding="utf-8").write(s)
    text = md(rep)
    if a.md:
        open(a.md, "w", encoding="utf-8").write(text)
    print(text)


if __name__ == "__main__":
    main()
