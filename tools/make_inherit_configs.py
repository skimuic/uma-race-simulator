#!/usr/bin/env python3
"""Equal-build study configs with the inherited uniques chosen per map (exploratory; Sean 2026-12-22).

Usage: python3 -I tools/make_inherit_configs.py PICKS_DIR

PICKS_DIR/picks_{ideal,mostrun}.csv: meta,course,style,chara,first,second. chara 0 is the default pair; a row with a
chara_id is the pair for that character, whose own unique is one of the candidates. Written beside study_{m}_eq_v6.json:

  study_{m}_eq_v7.json          ideal pairs on all maps, full study;
  study_{m}_eq_v7_mostrun.json  most-run pairs on all maps, MAIN P1 only;
  study_{m}_eq_v7_back.json     ideal pairs on the 14 maps whose late race starts on the backstretch, v6 pairs
                                elsewhere, MAIN P1 only.

Only the two inherited uniques of each kit change: every inherit costs 200 SP, so the rest of the kit and the budget
stay as in v6. Roster, stamina, seeds and study block are v6's, so a v7 - v6 difference is paired. The P1-only runs
reuse the value table and comparator selection of the full v7 run.
"""
import copy
import csv
import json
import os
import sys

D = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "configs", "draft5v5")
BACK = {10105, 10205, 10309, 10404, 10506, 10608, 10810, 10811, 10909, 10914, 11004, 11302, 11303, 11404}


def inherit(s):
    return 900000 <= s < 1000000


def swap(cfg, picks, courses):
    e = cfg["stat_override"]["equal"]
    old, table, index = e["kits"], [], {}
    chara = {str(r["card_id"]): r["chara_id"] for r in cfg["roster"]}
    for variant in ("kit", "kit_own_off"):
        for course, cards in e[variant].items():
            for card, styles in cards.items():
                for st, k in styles.items():
                    kit = [list(x) for x in old[k]]
                    if int(course) in courses:
                        at = [i for i, (s, _) in enumerate(kit) if inherit(s)]
                        pair = picks.get((int(course), st, chara[card])) or picks[(int(course), st, 0)]
                        assert len(at) == 2 and len(set(pair)) == 2, (course, card, st)
                        assert all(1000 + (s % 10000) // 10 != chara[card] for s in pair), (course, card, st, pair)
                        for i, s in zip(at, pair):
                            kit[i] = [s, 1]
                    key = json.dumps(kit)
                    if key not in index:
                        index[key] = len(table)
                        table.append(kit)
                    styles[st] = index[key]
    e["kits"] = table


def main():
    picks = {}
    for arm in ("ideal", "mostrun"):
        with open(os.path.join(sys.argv[1], f"picks_{arm}.csv"), encoding="utf-8") as fh:
            for r in csv.DictReader(fh):
                picks.setdefault((arm, r["meta"]), {})[(int(r["course"]), r["style"], int(r["chara"]))] = (
                    int(r["first"]), int(r["second"]))
    for m in ("now", "then"):
        base = json.load(open(os.path.join(D, f"study_{m}_eq_v6.json"), encoding="utf-8"))
        every = {x["course_set_id"] for x in base["maps"]}
        assert BACK <= every
        for name, arm, courses, what in (("", "ideal", every, "inherits per map (most time saved)"),
                                         ("_mostrun", "mostrun", every, "inherits per map (most-run that fire in time)"),
                                         ("_back", "ideal", BACK, "inherits per map on backstretch starts only")):
            c = copy.deepcopy(base)
            c["label"] = f"study-{m}-eq-v7{name.replace('_', '-')}"
            c["stat_override"]["equal"]["label"] += f"; v7: {what}"
            swap(c, picks[(arm, m)], courses)
            if name:
                c["study"]["main"] = {"p1_blocks": c["study"]["main"]["p1_blocks"], "p2_matches": 0, "p4_matches": 0}
                c["study"]["p3_drafts"] = 0
                c["study"]["recovery_off_courses"] = []
                c["study"]["own_skills_off"] = False
            with open(os.path.join(D, f"study_{m}_eq_v7{name}.json"), "w", encoding="utf-8") as fh:
                json.dump(c, fh, ensure_ascii=False, indent=1)
                fh.write("\n")
            print("wrote", f"study_{m}_eq_v7{name}.json", len(c["stat_override"]["equal"]["kits"]), "kits")


if __name__ == "__main__":
    main()
