#!/usr/bin/env python3
"""Equal-build arm (Sean, 2026-12-17): one standardized build per role, so only each Uma's own skills differ.

Usage (run with -I; the logs and GameTora data are untrusted data):
    python3 -I tools/build_equal_kits.py BASE_CONFIG META GM_OUT OTHER_GM_OUT SPLIT SNAPSHOT OUT_CONFIG
        --stats SPD,POW,GUTS,WIZ --stamina-cap N --label L --seed-offset N
        [--names data/names.json] [--db data/master_sim.db] [--report OUT.md]

BASE_CONFIG is a study config with a stat_override block (the std arm); its maps, roster, study block and solver
are kept. GM_OUT / OTHER_GM_OUT are tools/gm_templates.py outputs of this meta's logs and of the other meta's logs;
only TRAINING-partition races of SPLIT are used (hold-out races are never read). SNAPSHOT is
tools/gametora_snapshot.py output. The stamina table is emptied: fill it with `draft5v5 std-stamina` and
tools/fill_std_stamina.py --cap N.

Rule (approved by Sean 2026-12-17 15:05 UTC):
  Stats: one line for every style (--stats), stamina per course x style capped at --stamina-cap.
  Aptitudes: the outfit's GAME BASE grades (names.json card[4:8] distance, [8:12] style, [12:14] turf/dirt).
    Distance and surface then follow the spark rule (raise_aptitude_from 3 = E, budget 4, closer first; harness).
    Style: base + up to 2 grades, never past A (style_raise = 2; harness).
  Skills, per (map, outfit, style), filled in this order inside an SP budget = Q90 of the nominal skill cost of
  this meta's distinct training builds (build_roles.Costs, nearest rank):
    1. the outfit's unique, level = the meta's modal logged unique level (cost 0);
    2. Runaway roles only: Runaway (202051);
    3. the outfit's own GOLD skills (GameTora starting, awakening and career-event lists, engine rarity 2) that can
       fire on the map; in Now an own skill with a Global evolution is replaced by its evolved form (the Then logs
       hold no evolved skill, so Then has none);
    4. the two most-run inherited uniques (9xxxxx) of this meta for the style and distance category (Runaway roles:
       of the logged Runaway builds), that can fire on the map and are not the outfit's own character;
    5. the outfit's own WHITE skills that at least half of its logged builds in that style run (a same-group
       variant or the evolved form counts); with fewer than 5 distinct builds in this meta both metas are pooled;
    6. the shared style kit: generic skills by share of this meta's distinct builds of the style (Runaway = Front)
       at the distance category (whole style when that cell has < 20 builds), share >= 10%, that can fire.
  A skill that would push the kit past the budget is skipped (a gold replaces its same-group white and is charged
  the cumulative cost; an evolved skill counts as the top of its base's chain). "Can fire": no static condition rules it out on the map: distance_type, ground_type,
  running_style, track_id, rotation and is_basis_distance are checked; everything dynamic counts as possible.
  The own-skills-off kit (P1 check) drops layers 1, 3 and 5 and refills layer 6 to the same budget.
"""
import argparse
import collections
import csv
import json
import math
import os
import re
import sqlite3
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from build_roles import Costs, fingerprint, q_nearest  # noqa: E402

RUNAWAY = 202051
STYLE_NUM = {"front": 1, "pace": 2, "late": 3, "end": 4, "runaway": 1}
STATS = ("speed", "stamina", "pow", "guts", "wiz")
APTS = ("proper_distance", "proper_running_style", "proper_ground")
MIN_POOL, MIN_OWN, OWN_SHARE, KIT_SHARE = 20, 5, 0.5, 0.10


def dist_cat(d):
    return 0 if d <= 1400 else 1 if d <= 1800 else 2 if d <= 2400 else 3


def read(path, part, files_meta):
    out = []
    with open(path, encoding="utf-8") as fh:
        for r in csv.DictReader(fh):
            if part.get(r["file"]) != "train":
                continue
            b = {
                "file": r["file"], "chara_id": int(r["chara_id"]), "card_id": int(r["card_id"]), "style": r["style"],
                "dcat": dist_cat(int(r["distance"])),
                **{k: int(r[k]) for k in STATS},
                **{k: [int(x) for x in r[k].split()] for k in APTS},
                "skills": [tuple(int(x) for x in s.split(":")) for s in r["skills"].split()],
            }
            b["fp"] = fingerprint(b)
            out.append(b)
    return out


class Cond:
    """Static check of skill conditions against a map and style."""

    TERM = re.compile(r"^([a-z_0-9]+)(==|!=|>=|<=|>|<)(-?\d+)$")
    STATIC = ("distance_type", "ground_type", "running_style", "track_id", "rotation", "is_basis_distance")

    def __init__(self, db):
        self.rows = {}
        for r in sqlite3.connect(db).execute(
                "select id, precondition_1, condition_1, precondition_2, condition_2 from skill_data"):
            self.rows[r[0]] = r[1:]

    @staticmethod
    def ok_expr(expr, ctx):
        if not expr:
            return True
        for grp in expr.split("@"):
            good = True
            for t in grp.split("&"):
                m = Cond.TERM.match(t)
                if not m or m.group(1) not in ctx:
                    continue
                a, op, b = ctx[m.group(1)], m.group(2), int(m.group(3))
                if not {"==": a == b, "!=": a != b, ">=": a >= b, "<=": a <= b, ">": a > b, "<": a < b}[op]:
                    good = False
                    break
            if good:
                return True
        return False

    def can_fire(self, sid, ctx):
        r = self.rows.get(sid)
        if r is None:
            return False
        p1, c1, p2, c2 = r
        if self.ok_expr(p1, ctx) and self.ok_expr(c1, ctx):
            return True
        return bool(c2) and self.ok_expr(p2, ctx) and self.ok_expr(c2, ctx)


def main():
    ap = argparse.ArgumentParser()
    for x in ("base", "meta", "gm_out", "other_gm_out", "split", "snapshot", "out"):
        ap.add_argument(x)
    ap.add_argument("--stats", required=True)
    ap.add_argument("--stamina-cap", type=int, required=True)
    ap.add_argument("--label", required=True)
    ap.add_argument("--seed-offset", type=int, required=True)
    ap.add_argument("--names", default="data/names.json")
    ap.add_argument("--db", default="data/master_sim.db")
    ap.add_argument("--report")
    ap.add_argument("--runaway-inherits", choices=("pooled", "by_distance"), default="pooled",
                    help="Runaway inherited uniques: pooled over eras/distances (prereg-v3) or this meta by distance "
                         "category (prereg-v6)")
    a = ap.parse_args()
    meta, other = a.meta, ("now" if a.meta == "then" else "then")

    names = json.load(open(a.names, encoding="utf-8"))
    cfg = json.load(open(a.base, encoding="utf-8"))
    snap = json.load(open(a.snapshot, encoding="utf-8"))["cards"]
    costs = Costs(names, a.db)
    cond = Cond(a.db)
    db = sqlite3.connect(a.db)
    rarity = {i: r for i, r in db.execute("select id, rarity from skill_data")}
    group = {i: (g, rt) for i, g, rt in db.execute("select id, group_id, group_rate from skill_data")}
    # An evolved skill belongs to its base's chain (Codex, PR 17): same group key, ranked above every level of it, so
    # a kit never holds an evolved skill and its base (the engine would run both for one chain's cost).
    for k, v in names["skill_evolve"].items():
        base = v[2]
        if base in group:
            group[int(k)] = (group[base][0], 1_000)
    courses = {i: (d, g, t, tr) for i, d, g, t, tr in
               db.execute("select id, distance, ground, turn, race_track_id from race_course_set")}
    split = json.load(open(a.split, encoding="utf-8"))
    part = {m: {} for m in ("then", "now")}
    for g in split["groups"]:
        for f in g["files"]:
            part[g["meta"]][f] = g["partition"]
    logs = {meta: read(os.path.join(a.gm_out, "gm_builds.csv"), part[meta], meta),
            other: read(os.path.join(a.other_gm_out, "gm_builds.csv"), part[other], other)}

    all_uniques = {row[2] for row in names["card"].values()}
    is_unique = lambda s: s in all_uniques  # noqa: E731
    evolved_ok = meta == "now"

    def distinct(bs, key=lambda b: b["fp"]):
        d = {}
        for b in bs:
            d.setdefault(key(b), b)
        return list(d.values())

    mine = logs[meta]
    dist_all = distinct(mine)
    budget = q_nearest([costs.cost([s for s, _ in b["skills"]], is_unique)[0] for b in dist_all], 0.9)
    ulv = collections.Counter(l for b in dist_all for s, l in b["skills"] if s in all_uniques)
    unique_level = ulv.most_common(1)[0][0]

    # Per (style, distance category): distinct builds; style key "runaway" for the logged Runaway builds.
    by_sd = collections.defaultdict(list)
    for b in distinct(mine, key=lambda b: (b["fp"], b["dcat"])):
        by_sd[(b["style"], b["dcat"])].append(b)
    by_s = collections.defaultdict(list)
    for b in dist_all:
        by_s[b["style"]].append(b)

    def share_rank(pool, keep):
        n = len(pool)
        c = collections.Counter(s for b in pool for s in {x for x, _ in b["skills"]} if keep(s))
        return [(s, k / n) for s, k in sorted(c.items(), key=lambda kv: (-kv[1], kv[0]))]

    def generic(s):
        return (s not in all_uniques and not 900000 <= s < 1000000 and s < 100_000_000 and s != RUNAWAY
                and group.get(s, (0, 0))[1] >= 0 and s in rarity)

    def pool_for(style, dcat):
        p = by_sd.get((style, dcat), [])
        return p if len(p) >= MIN_POOL else by_s.get(style, [])

    kit_rank = {(st, d): [x for x in share_rank(pool_for(st, d), generic) if x[1] >= KIT_SHARE]
                for st in ("front", "pace", "late", "end") for d in range(4)}
    inh_rank = {}
    for st in ("front", "pace", "late", "end"):
        for d in range(4):
            inh_rank[(st, d)] = share_rank(pool_for(st, d), lambda s: 900000 <= s < 1000000)
    if a.runaway_inherits == "pooled":
        rw = by_s.get("runaway", [])
        if len(rw) < MIN_POOL:
            rw = rw + distinct(logs[other])
            rw = [b for b in rw if b["style"] == "runaway"]
        for d in range(4):
            inh_rank[("runaway", d)] = share_rank(rw, lambda s: 900000 <= s < 1000000)
    else:
        # prereg-v6 (red-team RT-B-10): this meta only, by distance category. Runaway builds at the category, else
        # this meta's Runaway builds at any distance, else the Front pool of the category (Runaway = Front kit);
        # a Runaway pool needs MIN_OWN (5) distinct builds, the threshold of the own-skill layer.
        for d in range(4):
            rw = by_sd.get(("runaway", d), [])
            if len(rw) < MIN_OWN:
                rw = by_s.get("runaway", [])
            if len(rw) < MIN_OWN:
                rw = pool_for("front", d)
            inh_rank[("runaway", d)] = share_rank(rw, lambda s: 900000 <= s < 1000000)

    # Own white skill shares per (card, style): this meta, pooled with the other when < MIN_OWN distinct builds.
    def own_pool(card, style):
        p = [b for b in dist_all if b["card_id"] == card and b["style"] == style]
        if len(p) < MIN_OWN:
            p = p + [b for b in distinct(logs[other]) if b["card_id"] == card and b["style"] == style]
        return p

    def evolve(card, s):
        if not evolved_ok:
            return s
        for old, new in snap[str(card)]["evolutions"]:
            if old == s and new in rarity:
                return new
        return s

    def ctx(course, style):
        d, g, turn, tr = courses[course]
        return {"distance_type": dist_cat(d) + 1, "ground_type": g, "running_style": STYLE_NUM[style],
                "track_id": tr, "rotation": turn, "is_basis_distance": int(d % 400 == 0)}

    report = collections.defaultdict(list)

    def build(card, chara, style, course, own_on):
        cx = ctx(course, style)
        d = dist_cat(courses[course][0])
        kit, order = {}, []  # group -> id

        def cost(ids):
            return costs.cost(ids, is_unique)[0]

        def add(s, mandatory=False):
            if s not in rarity or not cond.can_fire(s, cx):
                return False
            g, rt = group.get(s, (s, 0))
            if g in kit:
                old = kit[g]
                if old == s or group[old][1] >= rt:
                    return False
                trial = [x for x in kit.values() if x != old] + [s]
            else:
                old = None
                trial = list(kit.values()) + [s]
            if not mandatory and cost(trial) > budget:
                return False
            if old is not None:
                order.remove(old)
            kit[g] = s
            order.append(s)
            return True

        sn = snap[str(card)]
        if own_on:
            u = names["card"][str(card)][2]
            kit[group.get(u, (u, 0))[0]] = u
            order.append(u)
        if style == "runaway":
            add(RUNAWAY, mandatory=True)
        own = []
        for s in sn["starting"] + sn["awakening"] + sn["event"]:
            if s != RUNAWAY and s not in own:
                own.append(s)
        if own_on:
            for s in own:
                if rarity.get(s) == 2:
                    add(evolve(card, s))
        n_inh = 0
        for s, _ in inh_rank[(style, d)]:
            if n_inh == 2:
                break
            if 1000 + (s % 10000) // 10 == chara:
                continue
            if add(s):
                n_inh += 1
        if own_on:
            pool = own_pool(card, "front" if style == "runaway" else style)
            for s in own:
                if rarity.get(s) != 1:
                    continue
                g = group.get(s, (s, 0))[0]
                ev = evolve(card, s)
                if not pool:
                    continue
                k = sum(1 for b in pool if any(group.get(x, (x, 0))[0] == g or x == ev for x, _ in b["skills"]))
                if k / len(pool) >= OWN_SHARE:
                    add(ev)
        for s, _ in kit_rank[("front" if style == "runaway" else style, d)]:
            add(s)
        total = cost(list(kit.values()))
        lv = {x: (unique_level if x in all_uniques else 1) for x in order}
        return [[x, lv[x]] for x in order], total

    table, index = [], {}
    eq = {"kit": {}, "kit_own_off": {}}
    maps = [m["course_set_id"] for m in cfg["maps"]]
    over = []
    for variant, own_on in (("kit", True), ("kit_own_off", False)):
        for c in maps:
            cm = {}
            for r in cfg["roster"]:
                sm = {}
                for st in r["builds"]:
                    k, total = build(r["card_id"], r["chara_id"], st, c, own_on)
                    if total > budget:
                        over.append((variant, c, r["card_id"], st, total))
                    key = json.dumps(k)
                    if key not in index:
                        index[key] = len(table)
                        table.append(k)
                    sm[st] = index[key]
                    if own_on:
                        report[(r["card_id"], st)].append((c, k, total))
                cm[str(r["card_id"])] = sm
            eq[variant][str(c)] = cm
    apt = {}
    for r in cfg["roster"]:
        row = names["card"][str(r["card_id"])]
        apt[str(r["card_id"])] = {"distance": row[4:8], "style": row[8:12], "ground": row[12:14]}

    o = cfg["stat_override"]
    line = [int(x) for x in a.stats.split(",")]
    o["label"] = (f"equal builds (Sean 2026-12-17): one stat line {line} for every style, stamina per course x style "
                  f"capped at {a.stamina_cap}; game base aptitudes, distance/surface spark rule, style +2 max A; "
                  f"kits per map from tools/build_equal_kits.py, SP budget {budget}")
    o["stats"] = {s: line for s in ("front", "pace", "late", "end", "runaway")}
    o["stamina"] = {}
    o["solver"]["max"] = a.stamina_cap
    o["raise_aptitude_from"], o["aptitude_budget"], o["aptitude_order"] = 3, 4, "closer_first"
    o["equal"] = {
        "label": f"{meta}: budget {budget} SP (Q90 nominal), unique level {unique_level}, "
                 f"GameTora snapshot {os.path.basename(a.snapshot)}",
        "style_raise": 2,
        "aptitudes": apt,
        "kits": table,
        "kit": eq["kit"],
        "kit_own_off": eq["kit_own_off"],
    }
    cfg["label"] = a.label
    cfg["seed_offset"] = a.seed_offset
    cfg["study"]["own_skills_off"] = True
    json.dump(cfg, open(a.out, "w", encoding="utf-8"), ensure_ascii=False, separators=(",", ":"))
    print(f"{meta}: budget {budget}, unique level {unique_level}, {len(table)} distinct kits, "
          f"{sum(len(x) for x in table) / len(table):.1f} skills/kit, over budget {len(over)}")
    if a.report:
        sk = names["skill"]
        nm = lambda s: sk.get(str(s), [str(s)])[0]  # noqa: E731
        with open(a.report, "w", encoding="utf-8") as f:
            f.write(f"# Equal-build kits, {meta}\n\nBudget {budget} SP (Q90 nominal cost of the meta's distinct "
                    f"training builds), unique level {unique_level}. One example map per distance category and "
                    f"surface for each role; full kits are in the config.\n\n")
            for r in cfg["roster"]:
                for st in r["builds"]:
                    f.write(f"## {r['name']} {sn_title(snap, r['card_id'])} ({r['card_id']}) {st}\n\n")
                    seen = set()
                    for c, k, total in report[(r["card_id"], st)]:
                        d, g = dist_cat(courses[c][0]), courses[c][1]
                        if (d, g) in seen:
                            continue
                        seen.add((d, g))
                        f.write(f"- {c} ({courses[c][0]} m {'dirt' if g == 2 else 'turf'}, {total} SP): "
                                + ", ".join(nm(s) for s, _ in k) + "\n")
                    f.write("\n")


def sn_title(snap, card):
    return snap[str(card)].get("title") or ""


if __name__ == "__main__":
    main()
