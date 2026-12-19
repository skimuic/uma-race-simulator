#!/usr/bin/env python3
"""Write the prereg-v6 corrective configs from the frozen v1/v3 configs (DESIGN §6.15, red-team 2026-12-19).

Usage: python3 -I tools/make_v6_configs.py [--eq-now FILE --eq-then FILE]

Every v6 config keeps its predecessor's base_seed and seed_offset on purpose: the reruns use the same random
numbers, so a v6 - v1 difference comes from the fixes only (paired), not from new noise.

Main arm (study_{now,then}_v6.json from study_{now,then}.json):
  - roster = roles/{meta}_representative_v6.json (own base aptitudes for imputed roles, holdout_split_v2 logs);
  - aptitude_rule = the equal-build spark rule (E or better -> A, budget 4, closer first) for `spark` builds;
  - study.p4_veto = blind (alt_veto leaves the counter menu; Sean 2026-12-19);
  - draft.uma_steps with Team 2 vetoing first (Drafter audit).
Equal-build arm (study_{now,then}_eq_v6.json from study_{now,then}_eq.json):
  - equal kits from --eq-now / --eq-then (tools/build_equal_kits.py --runaway-inherits by_distance); the frozen
    stamina table is kept (stats and stamina rule unchanged);
  - study.eq_match_builds = true (one build per runner per match; Sean 2026-12-19), p4_veto = blind, Team 2 first.
Draft companion (draft_{now,then}_v6.json from draft_{now,then}_v1.json): v6 roster + aptitude rule, Team 2 first.
"""
import argparse
import copy
import json
import os

D = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "configs", "draft5v5")
SPARK = {"raise_aptitude_from": 3, "aptitude_budget": 4, "aptitude_order": "closer_first"}


def steps(spec):
    return [{"side": s, "action": a} for s, a in spec]


DRAFT_RULES_T2_VETO_FIRST = {
    "map_steps": steps([("first", "pick_map"), ("second", "pick_map")] * 4
                       + [("first", "veto_map"), ("second", "veto_map")]),
    "uma_steps": steps([("first", "pick_uma"), ("second", "pick_uma"), ("second", "pick_uma"), ("first", "pick_uma"),
                        ("first", "pick_uma"), ("second", "pick_uma"), ("second", "pick_uma"), ("first", "pick_uma"),
                        ("first", "pick_uma"), ("second", "pick_uma"),
                        ("second", "veto_uma"), ("first", "veto_uma"),
                        ("second", "pick_uma"), ("first", "pick_uma"), ("first", "pick_uma"), ("second", "pick_uma")]),
}


def load(name):
    return json.load(open(os.path.join(D, name), encoding="utf-8"))


def save(cfg, name):
    with open(os.path.join(D, name), "w", encoding="utf-8") as fh:
        json.dump(cfg, fh, ensure_ascii=False, indent=1)
        fh.write("\n")
    print("wrote", name)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--eq-now", required=True, help="build_equal_kits.py output (by_distance) for Now")
    ap.add_argument("--eq-then", required=True, help="build_equal_kits.py output (by_distance) for Then")
    a = ap.parse_args()
    for meta in ("now", "then"):
        roster = load(f"roles/{meta}_representative_v6.json")
        c = load(f"study_{meta}.json")
        assert c["label"] == f"study-{meta}-v1"
        c = copy.deepcopy(c)
        c["label"] = f"study-{meta}-v6"
        c["roster"] = roster
        c["aptitude_rule"] = SPARK
        c["draft"] = DRAFT_RULES_T2_VETO_FIRST
        c["study"]["p4_veto"] = "blind"
        save(c, f"study_{meta}_v6.json")

        e = copy.deepcopy(load(f"study_{meta}_eq.json"))
        new = json.load(open(a.eq_now if meta == "now" else a.eq_then, encoding="utf-8"))
        ne, oe = new["stat_override"]["equal"], e["stat_override"]["equal"]
        assert ne["aptitudes"] == oe["aptitudes"] and new["roster"] == e["roster"]
        oe["kits"], oe["kit"], oe["kit_own_off"] = ne["kits"], ne["kit"], ne["kit_own_off"]
        oe["label"] += "; prereg-v6: Runaway inherits by era and distance category"
        e["label"] = e["label"].rsplit("-v", 1)[0] + "-v6"
        e["draft"] = DRAFT_RULES_T2_VETO_FIRST
        e["study"]["p4_veto"] = "blind"
        e["study"]["eq_match_builds"] = True
        save(e, f"study_{meta}_eq_v6.json")

        d = copy.deepcopy(load(f"draft_{meta}_v1.json"))
        d["label"] = d["label"].replace("v1", "v6") if "v1" in d["label"] else d["label"] + "-v6"
        d["roster"] = roster
        d["aptitude_rule"] = SPARK
        d["draft"] = DRAFT_RULES_T2_VETO_FIRST
        save(d, f"draft_{meta}_v6.json")


if __name__ == "__main__":
    main()
