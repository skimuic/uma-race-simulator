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
import re
import statistics
import sys

CONSTRUCTS = ("P1", "P2", "P3", "P4")
# Range widths: of one focal statistic (theta), and of a paired excess (difference of two of them).
W_THETA = {"P1": 14.0, "P1m": 2.0, "P2": 2.0, "P3": 1.0, "P4": 14.0}


def rows(path):
    return read(path)[1]


def read(path):
    """(header metadata from the `# key=value` lines, data rows)."""
    meta = {}
    with open(path, encoding="utf-8") as fh:
        lines = []
        for l in fh:
            if l.startswith("#"):
                if "=" in l:
                    k, v = l[1:].strip().split("=", 1)
                    meta[k.strip()] = v.strip()
            else:
                lines.append(l)
    return meta, list(csv.DictReader(lines))


def p3_steps(cfg):
    """Pre-ban step indices of the study's P3 draft format (2 x prebans_per_team), or None if unknown."""
    name = cfg["study"].get("format")
    for f in cfg.get("formats") or []:
        if f.get("name") == name:
            return set(range(2 * int(f["prebans_per_team"])))
    m = re.fullmatch(r"(\d+)ban", name or "")
    return set(range(2 * int(m.group(1)))) if m else None


class DataError(ValueError):
    """Study outputs that are incomplete, duplicated or mixed (A8/red-team RT-B-03, RT-B-06, RT-B-20)."""


PROVENANCE_KEYS = ("label", "design_tag", "engine_commit", "engine_dirty", "executable_fnv64",
                   "data_dir_manifest_fnv64", "config_fnv64")


def resolve_missing_weight(cfg, override=None):
    """Full-pool share of the course(s) without engine data (RT-B-05). With frozen course weights it is
    1 - sum(weights over the runnable maps); without weights (equal weighting) it is 1/(runnable + missing courses).
    An explicit override (an era-specific sensitivity) is returned as given; the derived value is reported beside it."""
    st = cfg["study"]
    cw = st.get("course_weights") or {}
    n_missing = len(GLOBAL_POOL - {m["course_set_id"] for m in cfg["maps"]})
    if cw:
        derived = max(0.0, 1.0 - sum(cw.values()))
    else:
        derived = n_missing / (len(cfg["maps"]) + n_missing)
    return (derived if override is None else override), derived, n_missing


def _pool():
    p = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "configs", "draft5v5", "global_map_pool.json")
    try:
        j = json.load(open(p, encoding="utf-8"))
    except OSError:
        return set()
    items = j.get("maps", j) if isinstance(j, dict) else j
    return {int(m["course_set_id"]) for m in items}


GLOBAL_POOL = _pool()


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
        return self._interval(xs, width)

    def interval_unregistered(self, xs, width):
        """Same interval, but not counted against the registered family (sensitivity output)."""
        return self._interval(xs, width)

    def _interval(self, xs, width):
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

    def __init__(self, d, domain, missing_weight=None, strict=True):
        self.d, self.domain = d, domain
        tag = domain.lower()
        cfg = json.load(open(os.path.join(d, "config.json"), encoding="utf-8"))
        self.sel = json.load(open(os.path.join(d, "selection.json"), encoding="utf-8"))
        st = cfg["study"]
        sizes = st.get(tag, {})
        problems = []
        cw = {int(k): v for k, v in (st.get("course_weights") or {}).items()}
        maps = [m["course_set_id"] for m in cfg["maps"]]
        raw = {c: (cw[c] if cw else 1.0) for c in maps}
        tot = sum(raw.values())
        mw, derived, n_missing = resolve_missing_weight(cfg, missing_weight)
        if not 0 <= mw < 1:
            raise DataError(f"missing weight {mw} not in [0, 1)")
        self.w_missing, self.w_missing_derived = mw, derived
        # A course of the pool without engine data stays unevaluated whatever weight it gets (RT-B-09).
        self.n_unevaluated = n_missing if GLOBAL_POOL else (1 if mw > 0 else 0)
        self.w = {c: raw[c] / tot * (1 - mw) for c in maps}
        self.w_runnable = {c: raw[c] / tot for c in maps}
        self.reruns = st.get("p2_reruns", 4)
        self.groups = [g["name"] for g in self.sel["groups"]]
        self.counters = dict(zip(self.groups, self.sel["counters"]))
        self.provenance = {}

        def load(name):
            path = os.path.join(d, name)
            hdr, rs = read(path)
            self.provenance[name] = {k: hdr.get(k) for k in PROVENANCE_KEYS}
            return rs

        # P1: one row per (unit, block, course), complete grid.
        n1 = sizes.get("p1_blocks")
        p1 = {u: {} for u in self.groups}
        desc_rows = {u: {} for u in self.groups}
        self.p1_desc = collections.defaultdict(lambda: collections.Counter())
        for r in load(f"p1_{tag}.csv"):
            c, i, u = int(r["course_set_id"]), int(r["block"]), r["unit"]
            if u not in p1:
                problems.append(f"P1 unknown unit {u}")
                continue
            if (i, c) in p1[u]:
                problems.append(f"P1 duplicate {u}/{i}/{c}")
                continue  # the first row counts
            dd = int(r["team_f"]) - int(r["team_r"])
            p1[u][(i, c)] = dd
            direct = int(r["ind_f"]) - int(r["ind_r"])
            desc_rows[u][(i, c)] = {"direct": direct, "spillover": dd - direct,
                                    "allied_back": int(r["allyback_f"]) - int(r["allyback_r"]),
                                    "opp_back": int(r["oppback_f"]) - int(r["oppback_r"]),
                                    "opp_team": int(r["opp_f"]) - int(r["opp_r"])}
        blocks = sorted({i for u in p1 for (i, _) in p1[u]})
        if n1 is not None and blocks != list(range(n1)):
            problems.append(f"P1 blocks {len(blocks)} != registered {n1}")
        grid = {(i, c) for i in blocks for c in maps}
        for u in self.groups:
            if p1[u] and set(p1[u]) != grid:
                problems.append(f"P1 unit {u}: {len(grid - set(p1[u]))} missing (block, course) cells")
            if not p1[u] and blocks:
                problems.append(f"P1 unit {u} has no rows")
        p1 = {u: v for u, v in p1.items() if v}
        # Only blocks complete for every unit and course enter the statistics, so units stay paired by block and a
        # missing cell is never counted as a zero effect (with --allow-incomplete; strict runs are complete).
        full = [i for i in blocks if all((i, c) in v for v in p1.values() for c in maps)]
        if len(full) != len(blocks):
            problems.append(f"P1: {len(blocks) - len(full)} incomplete blocks left out of the statistics")
        self.p1 = {u: [sum(self.w[c] * v[(i, c)] for c in maps) for i in full] for u, v in p1.items()}
        self.p1_runnable = {u: [sum(self.w_runnable[c] * v[(i, c)] for c in maps) for i in full]
                            for u, v in p1.items()}
        self.p1_course = {u: {c: [v[(i, c)] for i in full] for c in maps} for u, v in p1.items()}
        self.blocks = full
        # Descriptive decomposition over the same blocks, so direct + spillover = the P1 mean.
        nb = max(1, len(full))
        for u in p1:
            for i in full:
                for c in maps:
                    for k, x in desc_rows[u][(i, c)].items():
                        self.p1_desc[u][k] += self.w[c] * x / nb
        self.maps = maps
        # P2 and the P1 match companion: keyed by block (RT-B-03).
        n2 = sizes.get("p2_matches")
        m2 = {u: {} for u in self.groups}
        for r in load(f"p2_{tag}.csv"):
            u, b = r["unit"], int(r["block"])
            if u not in m2:
                problems.append(f"P2 unknown unit {u}")
                continue
            if b in m2[u]:
                problems.append(f"P2 duplicate {u}/{b}")
                continue  # the first row counts
            ff, fr = int(r["flips_f"]), int(r["flips_r"])
            if not (0 <= ff <= self.reruns and 0 <= fr <= self.reruns):
                problems.append(f"P2 flips out of range {u}/{b}")
            if r["winner0_f"] not in ("A", "B") or r["winner0_r"] not in ("A", "B"):
                problems.append(f"P2 winner not A/B {u}/{b}")
            m2[u][b] = ((ff - fr) / self.reruns, (r["winner0_f"] == "A") - (r["winner0_r"] == "A"))
        for u, rec in m2.items():
            want = set(range(n2)) if n2 is not None else set(m2[self.groups[0]])
            if set(rec) != want:
                problems.append(f"P2 unit {u}: {len(want - set(rec))} missing, {len(set(rec) - want)} unexpected blocks")
        keys2 = sorted(set().union(*[set(v) for v in m2.values()])) if m2 else []
        self.p2 = {u: [rec[b][0] for b in keys2 if b in rec] for u, rec in m2.items() if rec}
        self.p1m = {u: [rec[b][1] for b in keys2 if b in rec] for u, rec in m2.items() if rec}
        self.p2_by = {u: {b: v[0] for b, v in rec.items()} for u, rec in m2.items() if rec}
        self.p1m_by = {u: {b: v[1] for b, v in rec.items()} for u, rec in m2.items() if rec}
        # P3: every draft has the same distinct steps (RT-B-06).
        self.p3 = collections.defaultdict(list)
        p3 = os.path.join(d, "p3_main.csv")
        if domain == "MAIN" and os.path.exists(p3):
            per = collections.defaultdict(lambda: collections.Counter())
            steps = collections.defaultdict(set)
            for r in load("p3_main.csv"):
                dr, sp = int(r["draft"]), int(r["step"])
                if sp in steps[dr]:
                    problems.append(f"P3 duplicate draft {dr} step {sp}")
                    continue  # the first row counts; a duplicate never enters the statistic
                steps[dr].add(sp)
                for g in self.groups:
                    per[dr][g] += int(r[f"changed_{g}"])
            n3 = st.get("p3_drafts")
            if n3 is not None and sorted(per) != list(range(n3)):
                problems.append(f"P3 drafts {len(per)} != registered {n3}")
            want3 = p3_steps(cfg)
            if want3 is not None:
                bad = sum(1 for v in steps.values() if v != want3)
                if bad:
                    problems.append(f"P3: {bad} drafts lack the format's pre-ban steps {sorted(want3)}")
            shapes = {frozenset(v) for v in steps.values()}
            if len(shapes) > 1:
                problems.append(f"P3 drafts have {len(shapes)} different step sets")
            for dr in sorted(per):
                for g in self.groups:
                    self.p3[g].append(per[dr][g] / len(steps[dr]))
        # P4 (selected counter, and the no-counter reference), keyed by block.
        n4 = sizes.get("p4_matches")
        self.p4, self.p4_none = collections.defaultdict(dict), collections.defaultdict(dict)
        for r in load(f"p4_{tag}.csv"):
            u, b = r["unit"], int(r["block"])
            res = (int(r["pts_f"]) - int(r["pts_r"])) / 7.0
            for pol, tgt in ((self.counters.get(u), self.p4), ("none", self.p4_none)):
                if r["policy"] == pol:
                    if b in tgt[u]:
                        problems.append(f"P4 duplicate {u}/{pol}/{b}")
                    else:
                        tgt[u][b] = res
        if n4:
            for u in self.groups:
                for nm, tgt in (("selected", self.p4), ("none", self.p4_none)):
                    if set(tgt.get(u, {})) != set(range(n4)):
                        problems.append(f"P4 {nm} unit {u}: {len(tgt.get(u, {}))} blocks != registered {n4}")
        # Provenance: every file of a run must come from the same run (RT-B-20).
        for k in PROVENANCE_KEYS:
            vals = {v[k] for v in self.provenance.values() if v[k] is not None}
            if len(vals) > 1:
                problems.append(f"files disagree on {k}: {sorted(vals)}")
        cfg_fnv = {v["config_fnv64"] for v in self.provenance.values() if v["config_fnv64"]}
        self.config_fnv64 = next(iter(cfg_fnv), None)
        self.problems = problems
        if problems and strict:
            raise DataError(f"{d}: " + "; ".join(problems[:10]) + (f" (+{len(problems) - 10} more)" if len(problems) > 10 else ""))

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

    def paired(self, construct, u, k):
        """Focal-group and comparator statistics on the same keys. P4 joins by block id; the other constructs are
        built on one shared, validated key list (P1 blocks, P2 blocks, P3 drafts)."""
        keyed = {"P4": self.p4, "P2": self.p2_by, "P1m": self.p1m_by}.get(construct)
        if keyed is not None:
            # Joined on block id; with --allow-incomplete only blocks present for both units are paired.
            a, b = keyed.get(u, {}), keyed.get(k, {})
            keys = sorted(set(a) & set(b))
            return [a[i] for i in keys], [b[i] for i in keys]
        return self.stat(construct, u), self.stat(construct, k)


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
            rr, s = meta.paired(cn, "runaway", k)
            if len(s) != len(rr) or not rr:
                per[k] = None
                continue
            per[k] = fam.interval([a - b for a, b in zip(rr, s)], 2 * W_THETA[cn])
        ivs = [v for v in per.values() if v]
        exc = None
        if ivs and len(ivs) == len(comps):
            exc = [min(v["lower"] for v in ivs), min(v["upper"] for v in ivs)]
        full = exc
        if cn == "P1" and exc is not None and meta.w_missing > 0:
            full = [exc[0] - 14 * meta.w_missing, exc[1] + 14 * meta.w_missing]
        norm = None
        if cn == "P1" and meta.p1_runnable.get("runaway"):
            # Runnable pool with the weights renormalised to 1 (RT-B-08); reported beside the registered form.
            rn = meta.p1_runnable["runaway"]
            ivn = [fam.interval_unregistered([a - b for a, b in zip(rn, meta.p1_runnable[k])], 2 * W_THETA[cn])
                   for k in comps if meta.p1_runnable.get(k)]
            if ivn and len(ivn) == len(comps):
                norm = [min(v["lower"] for v in ivn), min(v["upper"] for v in ivn)]
        if theta and cn == "P1" and meta.w_missing > 0:
            theta = dict(theta, lower=theta["lower"] - 7 * meta.w_missing, upper=theta["upper"] + 7 * meta.w_missing)
        out["constructs"][cn] = {
            "theta_runaway": theta,
            "paired_excess_by_comparator": per,
            "excess_runnable_pool": exc,
            "excess_runnable_pool_normalised": norm,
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
    out["c_abs"] = aggregate_abs(verdicts + course + (["inconclusive"] if meta.n_unevaluated > 0 else []))
    out["unevaluated_courses"] = meta.n_unevaluated
    out["missing_weight"] = {"used": meta.w_missing, "derived_from_config": meta.w_missing_derived}
    out["provenance"] = {"config_fnv64": meta.config_fnv64, "files": meta.provenance, "problems": meta.problems}
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--now", required=True)
    ap.add_argument("--then")
    ap.add_argument("--domain", default="MAIN")
    ap.add_argument("--method", choices=("eb", "hoeffding", "normal"), default="eb")
    ap.add_argument("--alpha", type=float, default=0.05)
    ap.add_argument("--missing-weight", type=float, default=None,
                    help="full-pool weight of the course(s) without engine data (11504). Default: derived from the "
                         "config (1 - sum of frozen course weights, or the equal-weight share); the derived value is "
                         "always reported beside the one used")
    ap.add_argument("--missing-weight-now", type=float, help="Now-meta 11504 share (default --missing-weight)")
    ap.add_argument("--missing-weight-then", type=float, help="Then-meta 11504 share (default --missing-weight)")
    ap.add_argument("--allow-incomplete", action="store_true",
                    help="report data problems (missing/duplicate units, provenance mismatch) instead of stopping")
    ap.add_argument("--out")
    a = ap.parse_args()
    mw_now = a.missing_weight if a.missing_weight_now is None else a.missing_weight_now
    mw_then = a.missing_weight if a.missing_weight_then is None else a.missing_weight_then
    for v in (mw_now, mw_then):
        if v is not None and not 0 <= v < 1:
            sys.exit("missing weights must be in [0, 1)")
    try:
        metas = {"now": Meta(a.now, a.domain, mw_now, strict=not a.allow_incomplete)}
        if a.then:
            metas["then"] = Meta(a.then, a.domain, mw_then, strict=not a.allow_incomplete)
    except DataError as e:
        sys.exit(f"data check failed: {e} (use --allow-incomplete to report instead)")
    m = family_size(list(metas.values()))
    fam = Family(a.method, a.alpha, m)
    scope = "joint two-era family" if len(metas) == 2 else "single-era family (not the registered joint family)"
    rep = {"method": a.method, "alpha": a.alpha, "family_size_M": m, "family_scope": scope, "domain": a.domain,
           "missing_weight": {n: {"used": mt.w_missing, "derived": mt.w_missing_derived} for n, mt in metas.items()},
           "data_problems": {n: mt.problems for n, mt in metas.items()}, "metas": {}}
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
    print(f"M = {m} ({scope}), intervals used {fam.used}, method {a.method}")
    for n, mt in metas.items():
        flag = "" if abs(mt.w_missing - mt.w_missing_derived) < 1e-9 else "  (override differs from derived)"
        print(f"{n}: missing weight used {mt.w_missing:.9f}, derived {mt.w_missing_derived:.9f}{flag}")
        for pr in mt.problems:
            print(f"{n}: DATA PROBLEM {pr}")
    for name, r in rep["metas"].items():
        print(f"{name}: C-Abs {r['c_abs']} (runnable pool {r['c_abs_runnable_pool']}); "
              + ", ".join(f"{c} {r['constructs'][c]['verdict']}" for c in CONSTRUCTS + ("P1m",)))
    if "c_rel" in rep:
        print("C-Rel", rep["c_rel"]["c_rel"], {c: rep["c_rel"][c]["verdict"] for c in CONSTRUCTS})


if __name__ == "__main__":
    main()
