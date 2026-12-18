#!/usr/bin/env python3
"""Build-resampling configs (DESIGN §6.14, Sean's review point 2; author's yes 2026-12-18).

Usage (run with -I; the logs are untrusted data):
    python3 -I tools/make_bootstrap_configs.py META GM_OUT BASE_STUDY_CONFIG OUT_DIR
        [--resamples 20] [--seed-start S] [--seed-step 1500000] [--p1-blocks 2048] [--drafter-umas FILE]

For r = 1..R: tools/build_roles.py --bootstrap-seed r rebuilds the representative roles from the meta's training
session groups resampled with replacement. A role of the base roster that the resample cannot build (its style was
seen only in groups left out) keeps its base build and is counted in `bootstrap_kept_base.json`; roles the resample
adds are dropped, so every resample has the base roster's roles and reuses the base run's VALUE_1 table and
comparator selection (copied into each run folder). Each config is the base study config with that roster, MAIN P1
only (p1_blocks, no P2/P3/P4, no calibration domains), a minimal value-table seed domain, and its own seed_offset.
"""
import argparse
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("meta")
    ap.add_argument("gm_out")
    ap.add_argument("base")
    ap.add_argument("out_dir")
    ap.add_argument("--resamples", type=int, default=20)
    ap.add_argument("--seed-start", type=int, required=True)
    ap.add_argument("--seed-step", type=int, default=1_500_000)
    ap.add_argument("--p1-blocks", type=int, default=2048)
    ap.add_argument("--split", default=os.path.join(HERE, "..", "configs", "draft5v5", "holdout_split_v1.json"))
    ap.add_argument("--drafter-umas", required=True)
    a = ap.parse_args()
    os.makedirs(a.out_dir, exist_ok=True)
    base = json.load(open(a.base, encoding="utf-8"))
    roles = {(u["card_id"], s) for u in base["roster"] for s in u["builds"]}
    kept = {}
    for r in range(1, a.resamples + 1):
        ro = os.path.join(a.out_dir, f"{a.meta}_bs{r:02d}_roles.json")
        so = os.path.join(a.out_dir, f"{a.meta}_bs{r:02d}_support.json")
        subprocess.run([sys.executable, "-I", os.path.join(HERE, "build_roles.py"), a.gm_out, a.split, a.meta, ro, so,
                        "--drafter-umas", a.drafter_umas, "--bootstrap-seed", str(r)],
                       check=True, stdout=subprocess.DEVNULL)
        bs = {u["card_id"]: u for u in json.load(open(ro, encoding="utf-8"))}
        roster, miss = [], []
        for u in base["roster"]:
            b = bs.get(u["card_id"], {"builds": {}})
            builds = {}
            for s, build in u["builds"].items():
                if s in b["builds"]:
                    builds[s] = b["builds"][s]
                else:
                    builds[s] = build
                    miss.append([u["card_id"], s])
            roster.append(dict(u, builds=builds))
        kept[r] = miss
        c = json.loads(json.dumps(base))
        c["label"] = f"{base['label']}-bs{r:02d}"
        c["roster"] = roster
        c["seed_offset"] = a.seed_start + (r - 1) * a.seed_step
        c["value_table"] = dict(c["value_table"], races_per_map=1, focal_per_stratum=None, replicates=1)
        st = c["study"]
        zero = {"p1_blocks": 0, "p2_matches": 0, "p4_matches": 0}
        st["cal_select"], st["cal_confirm"] = dict(zero), dict(zero)
        st["main"] = {"p1_blocks": a.p1_blocks, "p2_matches": 0, "p4_matches": 0}
        st["p3_drafts"] = 0
        st["recovery_off_courses"] = []
        st.pop("p3_arm", None)
        with open(os.path.join(a.out_dir, f"study_{a.meta}_bs{r:02d}.json"), "w", encoding="utf-8") as fh:
            json.dump(c, fh, ensure_ascii=False, indent=1)
        print(f"{a.meta} r={r:02d}: {len(miss)} base roles kept, seed_offset {c['seed_offset']}")
    json.dump(kept, open(os.path.join(a.out_dir, f"bootstrap_kept_base_{a.meta}.json"), "w"), indent=1)


if __name__ == "__main__":
    main()
