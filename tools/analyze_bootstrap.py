#!/usr/bin/env python3
"""Build-resampling analysis (DESIGN §6.14). Standard library only.

Usage:
    python3 -I tools/analyze_bootstrap.py --main MAIN_STUDY_DIR --runs RUN_DIR [RUN_DIR ...] [--missing-weight W]
        [--delta 0.05] [--out report.json]

Each RUN_DIR is one resample's study folder (p1_main.csv on its own seeds, P1 only). Per run, with the same weights and
statistic as analyze_study.py: theta_R (course-weighted Runaway P1), the paired excess point estimate against each
comparator group, and the excess E = min over comparators. Reported over the R runs: mean, SD, the 2.5% and 97.5%
nearest-rank values, the share of runs with E > 0 and with E > delta, and the build SD after removing simulation noise:
sd_build = sqrt(max(0, var(E_r) - mean(se_r^2))), se_r = the SD of the strongest-comparator block differences / sqrt(n).
A build-aware interval for the main run's excess point estimate: E_main +/- 1.96 sqrt(sd_build^2 + se_main^2).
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


def q(xs, p):
    s = sorted(xs)
    return s[max(0, math.ceil(p * len(s)) - 1)]


def summary(meta):
    r = meta.p1["runaway"]
    n = len(r)
    out = {"n_blocks": n, "theta_runaway": sum(r) / n, "excess_by_comparator": {}}
    best = None
    for k, s in meta.p1.items():
        if k == "runaway":
            continue
        d = [a - b for a, b in zip(r, s)]
        m = sum(d) / n
        se = statistics.stdev(d) / math.sqrt(n)
        out["excess_by_comparator"][k] = {"mean": m, "se": se}
        if best is None or m < best[0]:
            best = (m, se, k)
    out["excess"], out["excess_se"], out["strongest_comparator"] = best
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--main", required=True)
    ap.add_argument("--runs", nargs="+", required=True)
    ap.add_argument("--missing-weight", type=float, default=None,
                    help="11504 share; default derived from the config (see analyze_study.resolve_missing_weight)")
    ap.add_argument("--delta", type=float, default=0.05)
    ap.add_argument("--out")
    a = ap.parse_args()
    main_s = summary(AS.Meta(a.main, "MAIN", a.missing_weight))
    runs = [dict(summary(AS.Meta(d, "MAIN", a.missing_weight)), dir=d) for d in a.runs]
    e = [x["excess"] for x in runs]
    th = [x["theta_runaway"] for x in runs]
    var_e = statistics.variance(e) if len(e) > 1 else 0.0
    noise = sum(x["excess_se"] ** 2 for x in runs) / len(runs)
    sd_build = math.sqrt(max(0.0, var_e - noise))
    h = 1.96 * math.sqrt(sd_build ** 2 + main_s["excess_se"] ** 2)
    rep = {
        "resamples": len(runs), "delta": a.delta, "main": main_s, "runs": runs,
        "excess": {"mean": sum(e) / len(e), "sd": math.sqrt(var_e), "q025": q(e, 0.025), "q975": q(e, 0.975),
                   "share_above_0": sum(x > 0 for x in e) / len(e),
                   "share_above_delta": sum(x > a.delta for x in e) / len(e),
                   "mean_sim_noise_var": noise, "sd_build": sd_build},
        "theta_runaway": {"mean": sum(th) / len(th), "q025": q(th, 0.025), "q975": q(th, 0.975)},
        "build_aware_excess_interval": [main_s["excess"] - h, main_s["excess"] + h],
    }
    s = json.dumps(rep, indent=1)
    if a.out:
        open(a.out, "w", encoding="utf-8").write(s)
    x = rep["excess"]
    print(f"P1 excess over {len(runs)} resamples: mean {x['mean']:.3f}, SD {x['sd']:.3f}, 95% range "
          f"[{x['q025']:.3f}, {x['q975']:.3f}], share > 0: {x['share_above_0']:.2f}, share > delta: "
          f"{x['share_above_delta']:.2f}, build SD {x['sd_build']:.3f}")
    b = rep["build_aware_excess_interval"]
    print(f"Main run excess {main_s['excess']:.3f}; build-aware interval [{b[0]:.3f}, {b[1]:.3f}]")


if __name__ == "__main__":
    main()
