#!/usr/bin/env python3
"""Confirmatory analysis of `draft5v5 study` outputs (DESIGN §6.9; D1 S-01/S-03/S-12; Claude review C-1, C-2).

Usage:
    python3 -I tools/analyze_study.py --now NOW_DIR --then THEN_DIR [--domain MAIN] [--method eb|hoeffding|normal]
        [--alpha 0.05] [--missing-weight W] [--missing-weight-now W] [--missing-weight-then W] [--out report.json]

With course weights from Drafter picks the 11504 share differs by meta (configs/draft5v5/map_weights/*.json
missing_weight): pass --missing-weight-now and --missing-weight-then; each defaults to --missing-weight.

Each DIR is a study --out folder (config.json, selection.json, p1/p2/p3/p4_<domain>.csv). Only the standard
library is used, so ChatGPT/Codex can re-derive every number from the raw CSVs.

Estimands (focal group R = "runaway", comparators k = the other groups, all on the same seed blocks):
  P1  block statistic X_i = sum_c w_c (team_f - team_r) over every runnable course c (w = full-pool weights).
  P1m match companion from the P2 baselines: I(team A wins | focal) - I(team A wins | replacement).
  P2  Z_f - Z_r, Z = flips / reruns.
  P3  per draft, changed pre-ban decisions / 4.
  P4  (pts_f - pts_r) / scheduled races under the group's selected counter c*.
Paired excess (C-2): E_i = stat_R,i - stat_k,i; excess interval = [min_k L_k, min_k U_k].
C-Rel: Delta = theta_R,Now - theta_R,Then from the two separate intervals (no shared blocks).
Course safeguards: per runnable course, the paired excess of d_c. A course without engine data (11504) is
unevaluated: the full-pool P1 interval is widened by 7 w_missing (theta) or 14 w_missing (excess), and the all-course
safeguard cannot clear; the runnable-pool verdict is reported separately.

Intervals: Bonferroni over the whole registered family (M primitive intervals, counted below, both metas).
  eb (primary, C-1):  h = sqrt(2 V ln(3M/alpha) / n) + 3 W ln(3M/alpha) / n   (V = mean squared deviation)
  hoeffding:          h = W sqrt(ln(2M/alpha) / (2 n))
  normal:             h = z_{1 - alpha/(2M)} * sd / sqrt(n)
"""
import argparse
import collections
import csv
import json
import math
import os
import statistics
import sys

CONSTRUCTS = ("P1", "P2", "P3", "P4")
# Range widths: of one focal statistic (theta), and of a paired excess (difference of two of them).
W_THETA = {"P1": 14.0, "P1m": 2.0, "P2": 2.0, "P3": 1.0, "P4": 14.0}


def rows(path):
    with open(path, encoding="utf-8") as fh:
        lines = [l for l in fh if not l.startswith("#")]
    return list(csv.DictReader(lines))


def norm_ppf(p):
    """Inverse standard normal CDF (Acklam's rational approximation, |error| < 1.2e-9)."""
    a = [-3.969683028665376e+01, 2.209460984245205e+02, -2.759285104469687e+02, 1.383577518672690e+02,
         -3.066479806614716e+01, 2.506628277459239e+00]
    b = [-5.447609879822406e+01, 1.615858368580409e+02, -1.556989798598866e+02, 6.680131188771972e+01,
         -1.328068155288572e+01]
    c = [-7.784894002430293e-03, -3.223964580411365e-01, -2.400758277161838e+00, -2.549732539343734e+00,
         4.374664141464968e+00, 2.938163982698783e+00]
    d = [7.784695709041462e-03, 3.224671290700398e-01, 2.445134137142996e+00, 3.754408661907416e+00]
    lo = 0.02425
    if p < lo:
        q = math.sqrt(-2 * math.log(p))
        return (((((c[0] * q + c[1]) * q + c[2]) * q + c[3]) * q + c[4]) * q + c[5]) / \
            ((((d[0] * q + d[1]) * q + d[2]) * q + d[3]) * q + 1)
    if p > 1 - lo:
        return -norm_ppf(1 - p)
    q = p - 0.5
    r = q * q
    return (((((a[0] * r + a[1]) * r + a[2]) * r + a[3]) * r + a[4]) * r + a[5]) * q / \
        (((((b[0] * r + b[1]) * r + b[2]) * r + b[3]) * r + b[4]) * r + 1)


class Family:
    def __init__(self, method, alpha, m):
        self.method, self.alpha, self.m = method, alpha, m
        self.used = 0

    def interval(self, xs, width):
        self.used += 1
        n = len(xs)
        if n == 0:
            return None
        mean = sum(xs) / n
        if self.method == "eb":
            v = sum((x - mean) ** 2 for x in xs) / n
            lg = math.log(3 * self.m / self.alpha)
            h = math.sqrt(2 * v * lg / n) + 3 * width * lg / n
        elif self.method == "hoeffding":
            h = width * math.sqrt(math.log(2 * self.m / self.alpha) / (2 * n))
        else:
            sd = statistics.stdev(xs) if n > 1 else float("inf")
            h = norm_ppf(1 - self.alpha / (2 * self.m)) * sd / math.sqrt(n)
        return {"n": n, "mean": mean, "lower": mean - h, "upper": mean + h, "half_width": h}


def classify_abs(iv):
    if iv is None:
        return "inconclusive"
    if iv[0] > 0:
        return "outside"
    if iv[1] <= 0:
        return "within"
    return "inconclusive"


def classify_rel(iv):
    if iv is None:
        return "not_established"
    if iv[1] < 0:
        return "improved"
    if iv[0] > 0:
        return "worsened"
    return "not_established"


def aggregate_abs(vs):
    if any(v == "outside" for v in vs):
        return "outside"
    if vs and all(v == "within" for v in vs):
        return "within"
    return "inconclusive"


class Meta:
    """Per-block statistics of one study folder."""

    def __init__(self, d, domain, missing_weight):
        self.d, self.domain = d, domain
        tag = domain.lower()
        cfg = json.load(open(os.path.join(d, "config.json"), encoding="utf-8"))
        self.sel = json.load(open(os.path.join(d, "selection.json"), encoding="utf-8"))
        st = cfg["study"]
        cw = {int(k): v for k, v in (st.get("course_weights") or {}).items()}
        maps = [m["course_set_id"] for m in cfg["maps"]]
        raw = {c: (cw[c] if cw else 1.0) for c in maps}
        tot = sum(raw.values())
        self.w_missing = missing_weight
        self.w = {c: raw[c] / tot * (1 - missing_weight) for c in maps}
        self.reruns = st.get("p2_reruns", 4)
        self.groups = [g["name"] for g in self.sel["groups"]]
        self.counters = dict(zip(self.groups, self.sel["counters"]))
        # P1
        p1 = collections.defaultdict(lambda: collections.defaultdict(dict))
        self.p1_desc = collections.defaultdict(lambda: collections.Counter())
        for r in rows(os.path.join(d, f"p1_{tag}.csv")):
            c, i, u = int(r["course_set_id"]), int(r["block"]), r["unit"]
            dd = int(r["team_f"]) - int(r["team_r"])
            p1[u][i][c] = dd
            w = self.w[c]
            direct = int(r["ind_f"]) - int(r["ind_r"])
            self.p1_desc[u]["direct"] += w * direct
            self.p1_desc[u]["spillover"] += w * (dd - direct)
            self.p1_desc[u]["allied_back"] += w * (int(r["allyback_f"]) - int(r["allyback_r"]))
            self.p1_desc[u]["opp_back"] += w * (int(r["oppback_f"]) - int(r["oppback_r"]))
            self.p1_desc[u]["opp_team"] += w * (int(r["opp_f"]) - int(r["opp_r"]))
        self.blocks = sorted(next(iter(p1.values())).keys()) if p1 else []
        for u in self.p1_desc:
            for k in self.p1_desc[u]:
                self.p1_desc[u][k] /= max(1, len(self.blocks))
        self.p1 = {u: [sum(self.w[c] * x for c, x in p1[u][i].items()) for i in self.blocks] for u in p1}
        self.p1_course = {u: {c: [p1[u][i][c] for i in self.blocks] for c in maps} for u in p1}
        self.maps = maps
        # P2 and the P1 match companion
        self.p2, self.p1m = collections.defaultdict(list), collections.defaultdict(list)
        for r in rows(os.path.join(d, f"p2_{tag}.csv")):
            u = r["unit"]
            self.p2[u].append(int(r["flips_f"]) / self.reruns - int(r["flips_r"]) / self.reruns)
            self.p1m[u].append((r["winner0_f"] == "A") - (r["winner0_r"] == "A"))
        # P3
        self.p3 = collections.defaultdict(list)
        p3 = os.path.join(d, "p3_main.csv")
        if domain == "MAIN" and os.path.exists(p3):
            per = collections.defaultdict(lambda: collections.Counter())
            steps = collections.Counter()
            for r in rows(p3):
                steps[r["draft"]] += 1
                for g in self.groups:
                    per[r["draft"]][g] += int(r[f"changed_{g}"])
            for dr in sorted(per, key=int):
                for g in self.groups:
                    self.p3[g].append(per[dr][g] / steps[dr])
        # P4 (selected counter, and the no-counter reference)
        self.p4, self.p4_none = collections.defaultdict(dict), collections.defaultdict(dict)
        for r in rows(os.path.join(d, f"p4_{tag}.csv")):
            u, b = r["unit"], int(r["block"])
            res = (int(r["pts_f"]) - int(r["pts_r"])) / 7.0
            if r["policy"] == self.counters[u]:
                self.p4[u][b] = res
            if r["policy"] == "none":
                self.p4_none[u][b] = res

    def stat(self, construct, u):
        if construct == "P1":
            return self.p1.get(u, [])
        if construct == "P1m":
            return self.p1m.get(u, [])
        if construct == "P2":
            return self.p2.get(u, [])
        if construct == "P3":
            return self.p3.get(u, [])
        d = self.p4.get(u, {})
        return [d[b] for b in sorted(d)]


def family_size(metas):
    """Primitive intervals: per meta, theta_R for each construct (C-Rel), paired excess per comparator for each
    construct and the match companion, and paired course safeguards per comparator and runnable course."""
    m = 0
    for x in metas:
        k = len(x.groups) - 1
        m += len(CONSTRUCTS) + k * (len(CONSTRUCTS) + 1) + k * len(x.maps)
    return m


def analyse(meta, fam, name):
    out = {"meta": name, "constructs": {}, "course_safeguards": {}, "descriptive": {}}
    comps = [g for g in meta.groups if g != "runaway"]
    for cn in CONSTRUCTS + ("P1m",):
        r = meta.stat(cn, "runaway")
        theta = fam.interval(r, W_THETA[cn]) if cn != "P1m" else None
        per = {}
        for k in comps:
            s = meta.stat(cn, k)
            if len(s) != len(r) or not r:
                per[k] = None
                continue
            per[k] = fam.interval([a - b for a, b in zip(r, s)], 2 * W_THETA[cn])
        ivs = [v for v in per.values() if v]
        exc = None
        if ivs and len(ivs) == len(comps):
            exc = [min(v["lower"] for v in ivs), min(v["upper"] for v in ivs)]
        full = exc
        if cn == "P1" and exc is not None and meta.w_missing > 0:
            full = [exc[0] - 14 * meta.w_missing, exc[1] + 14 * meta.w_missing]
        if theta and cn == "P1" and meta.w_missing > 0:
            theta = dict(theta, lower=theta["lower"] - 7 * meta.w_missing, upper=theta["upper"] + 7 * meta.w_missing)
        out["constructs"][cn] = {
            "theta_runaway": theta,
            "paired_excess_by_comparator": per,
            "excess_runnable_pool": exc,
            "excess_full_pool": full,
            "verdict_runnable_pool": classify_abs(exc),
            "verdict": classify_abs(full),
        }
    # Course safeguards (P1 per runnable course).
    r = meta.p1_course.get("runaway", {})
    for c in meta.maps:
        per = []
        for k in comps:
            a, b = r.get(c, []), meta.p1_course.get(k, {}).get(c, [])
            per.append(fam.interval([x - y for x, y in zip(a, b)], 28.0) if a and len(a) == len(b) else None)
        iv = None if any(p is None for p in per) else [min(p["lower"] for p in per), min(p["upper"] for p in per)]
        out["course_safeguards"][c] = {"excess": iv, "verdict": classify_abs(iv)}
    out["descriptive"]["p1_decomposition"] = {u: dict(v) for u, v in meta.p1_desc.items()}
    red = {}
    for u in meta.groups:
        if meta.counters.get(u, "none") == "none":
            continue
        b = sorted(set(meta.p4[u]) & set(meta.p4_none[u]))
        d0 = [meta.p4_none[u][i] for i in b]
        dc = [meta.p4[u][i] for i in b]
        red[u] = {
            "counter": meta.counters[u],
            "d0_mean": sum(d0) / len(d0) if d0 else None,
            "dc_mean": sum(dc) / len(dc) if dc else None,
            "reliability_P(dc<d0)": sum(x < y for x, y in zip(dc, d0)) / len(b) if b else None,
            "unchanged": sum(x == y for x, y in zip(dc, d0)) / len(b) if b else None,
        }
    out["descriptive"]["p4_counter_reduction"] = red
    verdicts = [out["constructs"][c]["verdict"] for c in CONSTRUCTS] + [out["constructs"]["P1m"]["verdict"]]
    course = [v["verdict"] for v in out["course_safeguards"].values()]
    out["c_abs_runnable_pool"] = aggregate_abs(
        [out["constructs"][c]["verdict_runnable_pool"] for c in CONSTRUCTS + ("P1m",)] + course)
    # A course without engine data is unevaluated, so the all-course verdict can't clear.
    out["c_abs"] = aggregate_abs(verdicts + course + (["inconclusive"] if meta.w_missing > 0 else []))
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--now", required=True)
    ap.add_argument("--then")
    ap.add_argument("--domain", default="MAIN")
    ap.add_argument("--method", choices=("eb", "hoeffding", "normal"), default="eb")
    ap.add_argument("--alpha", type=float, default=0.05)
    ap.add_argument("--missing-weight", type=float, default=1 / 104,
                    help="full-pool weight of the course without engine data (11504); default 1/104 = equal weights")
    ap.add_argument("--missing-weight-now", type=float, help="Now-meta 11504 share (default --missing-weight)")
    ap.add_argument("--missing-weight-then", type=float, help="Then-meta 11504 share (default --missing-weight)")
    ap.add_argument("--out")
    a = ap.parse_args()
    mw_now = a.missing_weight if a.missing_weight_now is None else a.missing_weight_now
    mw_then = a.missing_weight if a.missing_weight_then is None else a.missing_weight_then
    for v in (mw_now, mw_then):
        if not 0 <= v < 1:
            sys.exit("missing weights must be in [0, 1)")
    metas = {"now": Meta(a.now, a.domain, mw_now)}
    if a.then:
        metas["then"] = Meta(a.then, a.domain, mw_then)
    m = family_size(list(metas.values()))
    fam = Family(a.method, a.alpha, m)
    rep = {"method": a.method, "alpha": a.alpha, "family_size_M": m, "domain": a.domain, "metas": {}}
    for name, meta in metas.items():
        rep["metas"][name] = analyse(meta, fam, name)
    if "then" in metas:
        rel = {}
        for cn in CONSTRUCTS:
            tn = rep["metas"]["now"]["constructs"][cn]["theta_runaway"]
            tt = rep["metas"]["then"]["constructs"][cn]["theta_runaway"]
            iv = None if not tn or not tt else [tn["lower"] - tt["upper"], tn["upper"] - tt["lower"]]
            rel[cn] = {"delta": iv, "verdict": classify_rel(iv)}
        vs = [rel[c]["verdict"] for c in CONSTRUCTS]
        rel["c_rel"] = ("contradicted" if "worsened" in vs else "supported" if all(v == "improved" for v in vs)
                        else "inconclusive")
        rep["c_rel"] = rel
    rep["intervals_used"] = fam.used
    if fam.used > m:
        sys.exit(f"used {fam.used} intervals but the registered family has M = {m}")
    txt = json.dumps(rep, indent=1, default=str)
    if a.out:
        open(a.out, "w", encoding="utf-8").write(txt)
    print(f"M = {m}, intervals used {fam.used}, method {a.method}")
    for name, r in rep["metas"].items():
        print(f"{name}: C-Abs {r['c_abs']} (runnable pool {r['c_abs_runnable_pool']}); "
              + ", ".join(f"{c} {r['constructs'][c]['verdict']}" for c in CONSTRUCTS + ("P1m",)))
    if "c_rel" in rep:
        print("C-Rel", rep["c_rel"]["c_rel"], {c: rep["c_rel"][c]["verdict"] for c in CONSTRUCTS})


if __name__ == "__main__":
    main()
