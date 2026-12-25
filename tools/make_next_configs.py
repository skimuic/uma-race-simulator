#!/usr/bin/env python3
r"""Tuning configs of the next version (docs/next-version.md): one stat total and one skill budget for every build.

Usage (run with -I; the logs are untrusted data):
    python3 -I tools/make_next_configs.py META GM_OUT OTHER_GM_OUT SPLIT DRAFTED.json OUT.json \
        [--runaway-builds BUILDS.txt] [--smoke]

Starts from configs/draft5v5/study_META_eq_v7.json: roster, maps, conditions, study block and the inherited uniques per
course stay. Only TRAINING-partition races of SPLIT are read. From this meta's distinct training builds:
  stat_total   90th percentile of the five-stat sum;
  skill_budget 90th percentile of the nominal skill cost (as in tools/build_equal_kits.py);
  stat bounds  1st and 99th percentile of each stat over all styles, inward to a multiple of 10;
  start lines  componentwise median per style;
  shared pool  generic skills run by at least 5% of the style's builds at the distance (whole style below 20 builds).
Runaway builds are rare in the training logs (Now 1, Then 19 distinct), so --runaway-builds adds more real Then builds,
Now uses both metas' Runaway builds, and every distance is pooled. The Runaway pool holds every generic skill run by at
least two of them plus the Front pool, ranked by the share of Runaway builds (the Front share counts as 5 more builds).
It can hold skills that need company at the front; the tuning run is what drops them.
Own skills come from the GameTora snapshot: golds are in the starting build, whites when at least half of the outfit's
logged builds in the style run them (Runaway: its Runaway builds, or its Front builds below 5). The tuning run then
tries leaving each one out or adding it.
"""
import argparse
import collections
import json
import os
import re
import sqlite3
import statistics
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from build_equal_kits import MIN_OWN, MIN_POOL, OWN_SHARE, RUNAWAY, STATS, STYLE_NUM, Cond, dist_cat, read  # noqa: E402
from build_roles import Costs, q_nearest  # noqa: E402

HERE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
CONF = os.path.join(HERE, "configs", "draft5v5")
STYLES = ("runaway", "front", "pace", "late", "end")
POOL_SHARE, GRADES = 0.05, 4
SEEDS = {"now": 1_300_000_000, "then": 1_450_000_000}
SHIFTS = [100, -100, 200, 50, -50, 300]  # Stamina moves the tuning run tries
SIZES = {
    "rungs": [(96, 600), (32, 1800), (8, 7200), (3, 16000)], "own_rungs": [(12, 1500), (3, 6000)], "rounds": 2,
    "drop": {"screen": 3000, "most": 8, "last": 12000}, "stamina": [(7, 1000), (3, 4000)], "uma_stamina": [(7, 800), (3, 3000)],
    "score": {"first": 512, "keep": 15, "second": 4096}, "lineup_races": 1024,
    "warp": {"by_mean": 2, "by_peak": 2, "peak_share": 0.1, "races": 2048}, "matches": {"matches": 8192, "pool": 40},
}
SMOKE = {
    "rungs": [(6, 6), (3, 8), (2, 10)], "own_rungs": [(3, 2), (2, 2)], "rounds": 1,
    "drop": {"screen": 2, "most": 2, "last": 4}, "stamina": [(3, 2)], "uma_stamina": [(3, 2)],
    "score": {"first": 1, "keep": 3, "second": 2}, "lineup_races": 2,
    "warp": {"by_mean": 1, "by_peak": 1, "peak_share": 0.1, "races": 2}, "matches": {"matches": 6, "pool": 40},
}


def read_builds(path, names, group, rarity):
    """Runaway builds from a text file: `Name (card_id)  spd/sta/pow/guts/wit ...`, then a line of skill names. A name
    that several skills share is read as the generic one."""
    ids = collections.defaultdict(list)
    for k, v in names["skill"].items():
        if int(k) in rarity:
            ids[v[0]].append(int(k))
    out = []
    lines = open(path, encoding="utf-8").read().split("PART 2")[-1].splitlines()
    for head, skills in zip(lines, lines[1:]):
        m = re.match(r"^.+ \((\d+)\)  (\d+)/(\d+)/(\d+)/(\d+)/(\d+)", head)
        if not m:
            continue
        known = [min(ids[x], key=lambda s: (s >= 900000, s)) for x in skills.strip().split(", ") if ids.get(x)]
        if RUNAWAY in known:
            out.append({"card_id": int(m[1]), "style": "runaway", "skills": [(s, 1) for s in known],
                        **dict(zip(STATS, map(int, m.groups()[1:])))})
    return out


def lineup_types():
    """Teams as [Runaways, Fronts, Paces, Lates or Ends]. Four runners with 0 to 3 Fronts plus one open seat: team A
    tries a Pace (the comparison), a Runaway, one more Front or a Late/End, team B a Pace or its own Runaway. Then
    two Runaways on team A."""
    four = [(0, 2, 2), (1, 1, 2), (2, 1, 1), (3, 1, 0)]

    def team(x, seat):
        t = [0, *x]
        t[seat] += 1
        return t

    out = []
    for b in four:
        for sb in (2, 0):
            for a in four:
                ref = len(out)
                out += [{"a": team(a, sa), "b": team(b, sb), "vs": ref} for sa in (2, 0, 1, 3)]
                if sb == 2 and a[0] in (1, 2):
                    out.append({"a": [2, a[0], 0, a[2]], "b": team(b, sb), "vs": ref + 1})
    return out


def main():
    ap = argparse.ArgumentParser()
    for x in ("meta", "gm_out", "other_gm_out", "split", "drafted", "out"):
        ap.add_argument(x)
    ap.add_argument("--runaway-builds", help="text file of more real Then Runaway builds (stats and skill names)")
    ap.add_argument("--smoke", action="store_true", help="tiny sizes, for tests")
    a = ap.parse_args()
    meta, other = a.meta, ("now" if a.meta == "then" else "then")
    size = SMOKE if a.smoke else SIZES
    names = json.load(open(os.path.join(HERE, "data", "names.json"), encoding="utf-8"))
    dbp = os.path.join(HERE, "data", "master_sim.db")
    cfg = json.load(open(os.path.join(CONF, f"study_{meta}_eq_v7.json"), encoding="utf-8"))
    snap = json.load(open(os.path.join(CONF, "equal", "gametora_cards.json"), encoding="utf-8"))["cards"]
    drafted = json.load(open(a.drafted, encoding="utf-8"))
    assert drafted["meta"] == meta
    costs, cond, db = Costs(names, dbp), Cond(dbp), sqlite3.connect(dbp)
    rarity = dict(db.execute("select id, rarity from skill_data"))
    group = {i: (g, r) for i, g, r in db.execute("select id, group_id, group_rate from skill_data")}
    for k, v in names["skill_evolve"].items():
        if v[2] in group:
            group[int(k)] = (group[v[2]][0], 1_000)
    courses = {i: (d, g, t, tr) for i, d, g, t, tr in
               db.execute("select id, distance, ground, turn, race_track_id from race_course_set")}
    part = {"then": {}, "now": {}}
    for g in json.load(open(a.split, encoding="utf-8"))["groups"]:
        for f in g["files"]:
            part[g["meta"]][f] = g["partition"]
    logs = {m: read(os.path.join(d, "gm_builds.csv"), part[m], m) for m, d in ((meta, a.gm_out), (other, a.other_gm_out))}
    uniques = {row[2] for row in names["card"].values()}

    def distinct(bs, key=lambda b: b["fp"]):
        return list({key(b): b for b in reversed(bs)}.values())

    mine = distinct(logs[meta])
    total = q_nearest([sum(b[s] for s in STATS) for b in mine], 0.9)
    budget = q_nearest([costs.cost([s for s, _ in b["skills"]], uniques.__contains__)[0] for b in mine], 0.9)
    level = collections.Counter(x for b in mine for s, x in b["skills"] if s in uniques).most_common(1)[0][0]
    lo = [-(-q_nearest([b[s] for b in mine], 0.01) // 10) * 10 for s in STATS]
    hi = [q_nearest([b[s] for b in mine], 0.99) // 10 * 10 for s in STATS]
    start = {st: [round(statistics.median(b[s] for b in mine if b["style"] == st)) for s in STATS] for st in STYLES[1:]}
    # Then has Runaway builds of its own; Now borrows Then's.
    ran = [b for m in ((meta,) if meta == "then" else (meta, other)) for b in distinct(logs[m]) if b["style"] == "runaway"]
    if a.runaway_builds:
        ran += [b for b in read_builds(a.runaway_builds, names, group, rarity)
                if tuple(b[s] for s in STATS) not in {tuple(x[s] for s in STATS) for x in ran}]
    start["runaway"] = [round(statistics.median(b[s] for b in ran)) for s in STATS]

    def generic(s):
        return (s not in uniques and not 900000 <= s < 1000000 and s < 100_000_000 and s != RUNAWAY
                and group.get(s, (0, 0))[1] >= 0 and s in rarity)

    by_sd, by_s = collections.defaultdict(list), collections.defaultdict(list)
    for b in distinct(logs[meta], key=lambda b: (b["fp"], b["dcat"])):
        by_sd[(b["style"], b["dcat"])].append(b)
    for b in mine:
        by_s[b["style"]].append(b)
    shared = {}
    for st in STYLES[1:]:
        rows = []
        for d in range(4):
            pool = by_sd[(st, d)] if len(by_sd[(st, d)]) >= MIN_POOL else by_s[st]
            c = collections.Counter(s for b in pool for s in {x for x, _ in b["skills"]} if generic(s))
            rows.append([[s, round(k / len(pool), 5)] for s, k in sorted(c.items(), key=lambda x: (-x[1], x[0]))
                         if k / len(pool) >= POOL_SHARE])
        shared[st] = rows
    seen = collections.Counter(s for b in ran for s in {x for x, _ in b["skills"]} if generic(s))
    shared["runaway"] = []
    for front in shared["front"]:
        share = {s: 0.0 for s, k in seen.items() if k >= 2} | dict(front)
        rank = {s: round((seen[s] + 5 * p) / (len(ran) + 5), 5) for s, p in share.items()}
        shared["runaway"].append([[s, p] for s, p in sorted(rank.items(), key=lambda x: (-x[1], x[0]))])

    evolved = {(card, old): new for card, r in snap.items() for old, new in r["evolutions"]} if meta == "now" else {}
    own, unique, inherits = {}, {}, collections.defaultdict(lambda: collections.defaultdict(dict))
    eq = cfg["stat_override"]["equal"]
    for r in cfg["roster"]:
        card, sn, rows = r["card_id"], snap[str(r["card_id"])], {}
        unique[str(card)] = names["card"][str(card)][2]
        ids = [s for s in dict.fromkeys(sn["starting"] + sn["awakening"] + sn["event"]) if s != RUNAWAY and s in rarity]

        def evo(s):
            n = evolved.get((str(card), s), s)
            return n if n in rarity else s

        for st in r["builds"]:
            src = st
            if st == "runaway" and sum(b["card_id"] == card for b in ran) < MIN_OWN:
                src = "front"
            pool = [b for b in (ran if src == "runaway" else mine) if b["card_id"] == card and b["style"] == src]
            if len(pool) < MIN_OWN:
                pool += [b for b in distinct(logs[other]) if b["card_id"] == card and b["style"] == src]

            def taken(s):
                k = sum(any(group.get(x, (x, 0))[0] == group[s][0] or x == evo(s) for x, _ in b["skills"]) for b in pool)
                return bool(pool) and k / len(pool) >= OWN_SHARE

            rows[st] = ([[evo(s), True] for s in ids if rarity[s] == 2]
                        + [[evo(s), taken(s)] for s in ids if rarity[s] == 1 and group[s][1] >= 0])
            for m in cfg["maps"]:
                c = str(m["course_set_id"])
                kit = eq["kits"][eq["kit"][c][str(card)][st]]
                inherits[c][str(card)][st] = [s for s, _ in kit if 900000 <= s < 1000000]
        own[str(card)] = rows

    ids = {RUNAWAY} | set(unique.values()) | {s for v in shared.values() for d in v for s, _ in d}
    ids |= {s for v in own.values() for x in v.values() for s, _ in x}
    ids |= {s for c in inherits.values() for v in c.values() for x in v.values() for s in x}
    no_cost = sorted(s for s in ids if costs.cost([s], uniques.__contains__)[1])
    if no_cost:
        # No known price: leave the skill out rather than give it away.
        print("left out, no SP cost:", no_cost)
        for v in shared.values():
            v[:] = [[x for x in d if x[0] not in no_cost] for d in v]
        for v in own.values():
            for st in v:
                v[st] = [x for x in v[st] if x[0] not in no_cost]
        ids -= set(no_cost)
    skills = {str(s): [costs.cost([s], uniques.__contains__)[0], *group.get(s, (s, 0))] for s in sorted(ids)}
    blocked = {st: {} for st in STYLES}
    for m in cfg["maps"]:
        c = m["course_set_id"]
        d, g, turn, tr = courses[c]
        for st in STYLES:
            cx = {"distance_type": dist_cat(d) + 1, "ground_type": g, "running_style": STYLE_NUM[st], "track_id": tr,
                  "rotation": turn, "is_basis_distance": int(d % 400 == 0)}
            blocked[st][str(c)] = sorted(s for s in ids if not cond.can_fire(s, cx))

    weights = cfg["study"]["course_weights"]
    cards = {str(r["card_id"]): r["builds"] for r in cfg["roster"]}
    per_course = {}
    for m in cfg["maps"]:
        d, g, *_ = courses[m["course_set_id"]]
        cell = drafted["cells"][f"{dist_cat(d)}-{'dirt' if g == 2 else 'turf'}"]
        per_course[str(m["course_set_id"])] = {
            c: {st: w for st, w in v.items() if st in cards[c] and w > 0} for c, v in cell.items() if c in cards}
    o = cfg["stat_override"]
    o["label"] = (f"tuned builds: stat total {total}, skill budget {budget} SP, at most {GRADES} grades of raise over "
                  "distance, surface and style (Sean 2026-12-24); starting lines and kits until `draft5v5 tune` runs")
    o["aptitude_total"] = GRADES
    cfg["label"] = f"next-{meta}" + ("-smoke" if a.smoke else "")
    cfg["seed_offset"] = SEEDS[meta]
    cfg["value_table"]["draw_conditions"] = True
    cfg["next"] = {
        "style_mix": drafted["style_mix"], "drafted": per_course,
        "course_weights": {str(m["course_set_id"]): weights[str(m["course_set_id"])] for m in cfg["maps"]},
        "study_fields": True,
        "tune": {
            "stat_total": total, "stat_lo": lo, "stat_hi": hi, "start": start, "skill_budget": budget,
            "rungs": [{"keep": k, "races": n} for k, n in size["rungs"]],
            "own_rungs": [{"keep": k, "races": n} for k, n in size["own_rungs"]], "rounds": size["rounds"],
            "drop": size["drop"],
            "stamina": {"shifts": SHIFTS[:size["stamina"][0][0] - 1],
                        "course_rungs": [{"keep": k, "races": n} for k, n in size["stamina"]],
                        "uma_rungs": [{"keep": k, "races": n} for k, n in size["uma_stamina"]]},
            "book": {"skills": skills, "blocked": blocked, "shared": shared, "unique": unique, "unique_level": level,
                     "inherits": inherits, "own": own},
        },
        "score": size["score"],
        "lineups": {"types": lineup_types(), "races": size["lineup_races"]}, "warp": size["warp"],
        "matches": size["matches"],
    }
    if a.smoke:
        cfg["value_table"].update(races_per_map=4, focal_per_stratum=None, replicates=1)
    with open(a.out, "w", encoding="utf-8") as fh:
        json.dump(cfg, fh, ensure_ascii=False, separators=(",", ":"))
        fh.write("\n")
    print(f"{meta}: {len(ran)} Runaway builds")
    print(f"{meta}: {len(mine)} distinct training builds, stat total {total}, bounds {lo} - {hi}, budget {budget} SP, "
          f"unique level {level}\nstart lines {start}\nshared pool sizes",
          {st: [len(d) for d in v] for st, v in shared.items()})


if __name__ == "__main__":
    main()
