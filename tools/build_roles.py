#!/usr/bin/env python3
"""Role builds and the build-support manifest from training-partition logs (D1: S-13, S-15, S-16, build families).

Usage (run with -I; the logs are untrusted data):
    python3 -I tools/build_roles.py <gm_out_dir> <split.json> <meta> <out_roster.json> <out_support.json>
        [--drafter-umas FILE] [--min-share 0.5] [--kit majority|observed]
        [--family representative|equal_budget|low_resource|specialist]
        [--names data/names.json] [--db data/master_sim.db]

gm_out_dir is a tools/gm_templates.py output folder; split.json is a tools/holdout_split.py manifest. Only runners
of races in the meta's TRAINING groups are used to build roles. Hold-out records are counted, never used.

A role is (meta, outfit, running style). Identical trained builds (same outfit, style, stats, aptitudes and skill
list) are deduplicated by fingerprint before any share or median is taken. Per role, the source pool is the first
of (S-16 hierarchy):
  1. card:   distinct builds of this outfit and style, when there is at least one;
  2. chara:  distinct builds of the character and style (all its outfits), when there is at least one;
  3. pooled: distinct builds of the style over all outfits, if the outfit's base aptitude for it is >= B.
The pool's target is its componentwise median stats, modal aptitudes and the generic skills held by >= min_share of
its distinct builds. The role build is one complete observed ANCHOR from the pool (S-15), ranked by
  1. fewest missing target skills, 2. smallest sum |stat - median| / max(IQR, 1), 3. fewest aptitude disagreements
  with the modal aptitudes, 4. fewest generic skills outside the target, 5. fingerprint (tie key).
Kit "majority" (primary) then removes the anchor's generic skills outside the target; "observed" keeps them all
(the unmodified-anchor sensitivity). Unobserved skills are never added. Skills are then made the outfit's own:
other outfits' unique and evolved skills are dropped and the outfit's unique is added if missing.

Runaway (Global Runaway Umas only): a direct Runaway role uses the logged Runaway builds (style "runaway") of the
outfit, then of the character, under the same rules. With none, the Runaway build is the role's Front build plus
skill 202051 and is labelled synthetic (front_derived).

Families (build families section): "representative" has no resource ceiling. The others use pooled era ceilings
from the distinct training builds of the meta (all styles): nearest-rank Q_p(x) = sorted(x)[ceil(p n) - 1] of the
five-stat sum and of the nominal skill cost, p = 0.5 (equal_budget), 0.25 (low_resource), 0.9 (specialist).
A candidate must have stat sum <= the stat ceiling; its kit is then trimmed to the skill ceiling by removing
nonmandatory skills in increasing pool prevalence (skill id breaks ties). Among candidates the one closest to the
stat ceiling wins, then the anchor rank. A role with no candidate at any hierarchy level is UNSUPPORTED: it is left
out of the roster and listed in the support manifest.

Nominal skill cost (C-3): data/names.json skill_sp (engine data), which is already cumulative: a gold or upgraded
skill includes its lower same-group levels and an evolved skill costs its base chain (src/bin/extract_master.rs). A
listed skill is not charged again when a higher same-group skill or its evolved form is also listed. Unique skills
and negative skills (group_rate -1) cost 0. Skills with no cost are flagged.
Mandatory skills: the outfit's unique and, for Runaway roles, 202051.
"""
import argparse
import collections
import csv
import hashlib
import json
import math
import os
import sqlite3
import statistics
import sys

MIN_N = 1  # D1 S-16: direct observations are used wherever they exist; sparsity is reported, not hidden
B = 6
RUNAWAY_SKILL = 202051
RUNAWAY_UMAS = {1002: "Silence Suzuka", 1065: "Daitaku Helios", 1064: "Mejiro Palmer", 1066: "Twin Turbo"}
STYLE_APT_INDEX = {"front": 0, "pace": 1, "late": 2, "end": 3}
STYLE_RAISE, APT_A = 2, 7  # --own-aptitudes: style grade = base + 2, capped at A (as tools/build_equal_kits.py)
STYLES = ("front", "pace", "late", "end")
STATS = ("speed", "stamina", "pow", "guts", "wiz")
APTS = ("proper_distance", "proper_running_style", "proper_ground")
FAMILY_Q = {"equal_budget": 0.5, "low_resource": 0.25, "specialist": 0.9}


def q_nearest(xs, p):
    xs = sorted(xs)
    return xs[max(0, math.ceil(p * len(xs)) - 1)]


def fingerprint(b):
    key = [b["card_id"], b["style"], [b[k] for k in STATS], [b[k] for k in APTS], sorted(b["skills"])]
    return hashlib.sha256(json.dumps(key, separators=(",", ":")).encode()).hexdigest()[:16]


def read_builds(path):
    out = []
    with open(path, encoding="utf-8") as fh:
        for r in csv.DictReader(fh):
            b = {
                "file": r["file"], "chara_id": int(r["chara_id"]), "card_id": int(r["card_id"]), "style": r["style"],
                **{k: int(r[k]) for k in STATS},
                **{k: [int(x) for x in r[k].split()] for k in APTS},
                "skills": [tuple(int(x) for x in s.split(":")) for s in r["skills"].split()],
            }
            b["fp"] = fingerprint(b)
            out.append(b)
    return out


class Costs:
    def __init__(self, names, db):
        self.sp = {int(k): v for k, v in names["skill_sp"].items()}
        self.evolve = {int(k): v[2] for k, v in names["skill_evolve"].items()}
        self.group = {sid: (gid, rate) for sid, gid, rate in
                      sqlite3.connect(db).execute("select id, group_id, group_rate from skill_data")}

    def cost(self, ids, is_unique):
        """Nominal cost of a skill-id list and the ids with no known cost. skill_sp is already cumulative
        (extract_master adds lower same-group levels, and an evolved skill costs its base's chain), so a listed skill
        is skipped only when a higher same-group skill, or an evolved form of it, is listed too."""
        listed = set(ids)
        bases = {self.evolve[s] for s in ids if s in self.evolve}
        total, unknown = 0, []
        for sid in ids:
            if is_unique(sid):
                continue
            gid, rate = self.group.get(sid, (None, 0))
            if rate < 0:
                continue
            if sid in bases or any(
                o != sid and self.group.get(o, (None, 0))[0] == gid and self.group[o][1] > rate for o in listed
                if gid is not None
            ):
                continue
            if sid not in self.sp:
                unknown.append(sid)
                continue
            total += self.sp[sid]
        return total, unknown


def unique_of(card, names):
    row = names["card"].get(str(card))
    if row:
        return row[2]
    chara, v = divmod(card, 100)
    return 100000 + (v - 1) * 10000 + (chara % 1000) * 10 + 1


def target(pool, min_share):
    med = {k: statistics.median(b[k] for b in pool) for k in STATS}
    iqr = {k: max(1, q_nearest([b[k] for b in pool], 0.75) - q_nearest([b[k] for b in pool], 0.25)) for k in STATS}
    mode = {k: collections.Counter(tuple(b[k]) for b in pool).most_common(1)[0][0] for k in APTS}
    held = collections.Counter(sid for b in pool for sid in {s for s, _ in b["generic"]})
    skills = {sid for sid, n in held.items() if n >= min_share * len(pool) and sid != RUNAWAY_SKILL}
    prevalence = {sid: n / len(pool) for sid, n in held.items()}
    return med, iqr, mode, skills, prevalence


def rank_key(b, med, iqr, mode, tskills):
    have = {s for s, _ in b["generic"]}
    dist = sum(abs(b[k] - med[k]) / iqr[k] for k in STATS)
    apt = sum(x != y for k in APTS for x, y in zip(b[k], mode[k]))
    return (len(tskills - have), round(dist, 9), apt, len(have - tskills - {RUNAWAY_SKILL}), b["fp"])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("gm_out")
    ap.add_argument("split")
    ap.add_argument("meta")
    ap.add_argument("out_roster")
    ap.add_argument("out_support")
    ap.add_argument("--drafter-umas", default="configs/draft5v5/drafter_umas.json")
    ap.add_argument("--min-share", type=float, default=0.5)
    ap.add_argument("--kit", choices=("majority", "observed"), default="majority")
    ap.add_argument("--family", choices=("representative",) + tuple(FAMILY_Q), default="representative")
    ap.add_argument("--own-aptitudes", action="store_true",
                    help="prereg-v6: roles anchored on another outfit's build run this outfit's base aptitudes "
                         "(distance/surface raised per map by the config's aptitude_rule; style base + 2, max A)")
    ap.add_argument("--names", default="data/names.json")
    ap.add_argument("--db", default="data/master_sim.db")
    ap.add_argument("--bootstrap-seed", type=int, help="DESIGN §6.14: resample the meta's training session groups with "
                    "replacement (seeded); a group drawn k times counts as k distinct clusters (copy-tagged fingerprints)")
    a = ap.parse_args()

    names = json.load(open(a.names, encoding="utf-8"))
    outfits = json.load(open(a.drafter_umas, encoding="utf-8"))
    known = {r[0] for r in sqlite3.connect(a.db).execute("select id from skill_data")}
    costs = Costs(names, a.db)
    split = json.load(open(a.split, encoding="utf-8"))
    part, group_of = {}, {}
    for g in split["groups"]:
        if g["meta"] == a.meta:
            for f in g["files"]:
                part[f], group_of[f] = g["partition"], g["id"]
    if not part:
        sys.exit(f"no groups for meta {a.meta!r} in {a.split}")

    all_uniques = {row[2] for row in names["card"].values()} | {unique_of(int(o["id"]), names) for o in outfits}
    is_unique = lambda sid: sid in all_uniques  # noqa: E731

    def generic(skills, card):
        return [(s, l) for s, l in skills
                if s not in all_uniques and not (s >= 100_000_000 and s // 1000 != card)]

    raw = read_builds(os.path.join(a.gm_out, "gm_builds.csv"))
    train_raw = [b for b in raw if part.get(b["file"]) == "train"]
    boot = None
    if a.bootstrap_seed is not None:
        tg = sorted({group_of[f] for f, p in part.items() if p == "train"})
        draws = []
        for i in range(len(tg)):
            h = int.from_bytes(hashlib.sha256(f"runaway-bootstrap-v1|{a.meta}|{a.bootstrap_seed}|{i}".encode()).digest()[:8], "big")
            draws.append(tg[h % len(tg)])
        boot = collections.Counter(draws)
        # Cluster bootstrap: the k-th draw of a group goes to replicate layer k (copy tag on the fingerprint), so
        # repeated draws are not merged by the deduplication and multiplicities are kept. Within one layer the
        # estimator's own cross-group deduplication still applies (as in the base run, where a build seen in two
        # date groups counts once); layer 0 is exactly the base estimator on the groups drawn at least once.
        train_raw = [b if k == 0 else dict(b, fp=f"{b['fp']}#c{k}")
                     for b in train_raw for k in range(boot.get(group_of[b["file"]], 0))]
    hold_raw = [b for b in raw if part.get(b["file"]) == "holdout"]
    distinct, records, races, groups = {}, collections.Counter(), collections.defaultdict(set), collections.defaultdict(set)
    for b in train_raw:
        b["generic"] = generic(b["skills"], b["card_id"])
        distinct.setdefault(b["fp"], b)
        records[b["fp"]] += 1
    role_records = collections.Counter((b["card_id"], b["style"]) for b in train_raw)
    hold_records = collections.Counter((b["card_id"], b["style"]) for b in hold_raw)
    for b in train_raw:
        races[(b["card_id"], b["style"])].add(b["file"])
        groups[(b["card_id"], b["style"])].add(group_of[b["file"]])
    builds = sorted(distinct.values(), key=lambda b: b["fp"])
    by_card, by_chara, by_style = (collections.defaultdict(list) for _ in range(3))
    for b in builds:
        by_card[(b["card_id"], b["style"])].append(b)
        by_chara[(b["chara_id"], b["style"])].append(b)
        by_style[b["style"]].append(b)

    def skill_ids(b):
        return [s for s, _ in b["skills"]]

    stat_sums = [sum(b[k] for k in STATS) for b in builds]
    skill_costs = [costs.cost(skill_ids(b), is_unique)[0] for b in builds]
    ceilings = None
    if a.family != "representative":
        p = FAMILY_Q[a.family]
        ceilings = {"quantile": p, "stat_sum": q_nearest(stat_sums, p), "skill_cost": q_nearest(skill_costs, p)}
    resources = {"distinct_builds": len(builds),
                 "stat_sum": {f"q{int(p * 100)}": q_nearest(stat_sums, p) for p in (0.25, 0.5, 0.9)},
                 "skill_cost": {f"q{int(p * 100)}": q_nearest(skill_costs, p) for p in (0.25, 0.5, 0.9)}}

    def own(skills, card, uniq_level):
        uniq = unique_of(card, names)
        kept, removed, dropped_uniq = [], [], None
        for sid, lvl in skills:
            if sid in all_uniques and sid != uniq:
                dropped_uniq = lvl
                removed.append(sid)
            elif sid >= 100_000_000 and sid // 1000 != card:
                removed.append(sid)
            else:
                kept.append((sid, lvl))
        added = []
        if not any(s == uniq for s, _ in kept):
            kept.append((uniq, uniq_level or dropped_uniq or 4))
            added.append(uniq)
        unknown = [s for s, _ in kept if s not in known]
        kept = sorted((s for s in kept if s[0] in known))
        return kept, added, removed + unknown, unknown

    def trim(kit, mandatory, prev):
        """Remove nonmandatory skills in increasing pool prevalence (skill id ties) until the kit fits the skill
        ceiling. Returns (kit, removed, cost, ids without cost)."""
        cost, nocost = costs.cost([x for x, _ in kit], is_unique)
        order = sorted((s for s, _ in kit if s not in mandatory and not is_unique(s)), key=lambda s: (prev.get(s, 0.0), s))
        cut = []
        while cost > ceilings["skill_cost"] and order:
            s = order.pop(0)
            kit = [x for x in kit if x[0] != s]
            cut.append(s)
            cost, nocost = costs.cost([x for x, _ in kit], is_unique)
        return kit, cut, cost, nocost

    def make(card, chara, style, src_style, levels, uniq_level, runaway):
        """Try the hierarchy; return (build dict, provenance) or None."""
        apt_row = names["card"].get(str(card))
        apt = apt_row[8:12] if apt_row else None
        tiers = [("card", by_card[(card, src_style)]), ("chara", by_chara[(chara, src_style)])]
        if not runaway:
            ok = apt is not None and apt[STYLE_APT_INDEX[style]] >= B
            tiers.append(("pooled", by_style[src_style] if ok else []))
        mandatory = {unique_of(card, names)} | ({RUNAWAY_SKILL} if runaway else set())
        for tier, pool in tiers:
            if len(pool) < MIN_N:
                continue
            med, iqr, mode, tskills, prev = target(pool, a.min_share)
            cands = []
            for b in pool:
                rk = rank_key(b, med, iqr, mode, tskills)
                kit = list(b["skills"])
                trimmed = []
                if a.kit == "majority":
                    keep = tskills | mandatory
                    gen = {s for s, _ in b["generic"]}
                    trimmed = [s for s, _ in kit if s in gen and s not in keep]
                    kit = [(s, l) for s, l in kit if s not in trimmed]
                kit, added, removed, unknown = own(kit, card, uniq_level)
                if runaway and not any(s == RUNAWAY_SKILL for s, _ in kit):
                    kit.append((RUNAWAY_SKILL, 1))
                    added.append(RUNAWAY_SKILL)
                ssum = sum(b[k] for k in STATS)
                cost, nocost = costs.cost([s for s, _ in kit], is_unique)
                if ceilings:
                    if ssum > ceilings["stat_sum"]:
                        continue
                    kit, cut, cost, nocost = trim(kit, mandatory, prev)
                    trimmed += cut
                    if cost > ceilings["skill_cost"]:
                        continue
                    sel = (ceilings["stat_sum"] - ssum,) + rk
                else:
                    sel = rk
                cands.append((sel, b, kit, added, removed + trimmed, unknown, cost, nocost, ssum, rk))
            if not cands:
                continue
            sel, b, kit, added, removed, unknown, cost, nocost, ssum, rk = min(cands, key=lambda c: c[0])
            out = {k: b[k] for k in STATS}
            out.update({k: list(b[k]) for k in APTS})
            out["skills"] = [{"id": s, "level": l} for s, l in sorted(kit)]
            apt_from = "anchor"
            if a.own_aptitudes and b["card_id"] != card:
                if not apt_row:
                    sys.exit(f"--own-aptitudes: no base aptitudes for outfit {card} in names.json")
                # prereg-v6 (RT-B-02): a donor's trained grades are not this outfit's. Distance and surface start
                # from the outfit's game base grades and are raised per map by the config's aptitude_rule (spark);
                # style is the base grade + STYLE_RAISE, never past A (the equal-build rule, an S base counts as A).
                out["proper_distance"] = list(apt_row[4:8])
                out["proper_ground"] = list(apt_row[12:14])
                out["proper_running_style"] = [min(g + STYLE_RAISE, APT_A) for g in apt_row[8:12]]
                out["spark"] = True
                apt_from = "own_base_spark_rule"
            prov = {"aptitudes_from": apt_from, "template_source": tier, "pool_distinct_builds": len(pool),
                    "source_build_fingerprint": b["fp"].split("#c")[0], "source_card_id": b["card_id"],
                    "source_style": b["style"], "anchor_rank": list(rk[:4]),
                    "missing_target_skills": sorted(tskills - {s for s, _ in b["generic"]}),
                    "added_skills": sorted(set(added)), "removed_skills": sorted(set(removed)),
                    "nominal_stat_budget": ssum, "nominal_skill_budget": cost,
                    "skills_without_cost": sorted(set(nocost)), "unknown_to_engine": sorted(set(unknown))}
            return out, prov
        return None

    def support_class(n):
        return "imputed" if n == 0 else "very_sparse" if n < 5 else "sparse" if n < 10 else "directly_supported"

    roster, manifest = [], []
    for o in outfits:
        card = int(o["id"])
        chara = card // 100
        uniq = unique_of(card, names)
        lv = collections.Counter(l for b in train_raw if b["card_id"] == card for s, l in b["skills"] if s == uniq)
        uniq_level = lv.most_common(1)[0][0] if lv else None
        out = {}
        roles = list(STYLES) + (["runaway"] if chara in RUNAWAY_UMAS else [])
        for style in roles:
            key = (card, style)
            row = {"meta": a.meta, "outfit_id": card, "running_style": style,
                   "raw_runner_records": role_records[key], "distinct_training_builds": len(by_card[key]),
                   "distinct_training_races": len(races[key]), "distinct_session_groups": len(groups[key]),
                   "holdout_records": hold_records[key],
                   "support_classification": support_class(len(by_card[key]))}
            flags = []
            if style == "runaway":
                got = make(card, chara, style, "runaway", None, uniq_level, True)
                method = "direct_runaway"
                if got is None:
                    front = out.get("front")
                    if front is None:
                        got = None
                    else:
                        b, prov = front
                        b = json.loads(json.dumps(b))
                        prov = dict(prov)
                        if not any(s["id"] == RUNAWAY_SKILL for s in b["skills"]):
                            b["skills"] = sorted(b["skills"] + [{"id": RUNAWAY_SKILL, "level": 1}],
                                                 key=lambda s: s["id"])
                            prov["added_skills"] = sorted(set(prov["added_skills"]) | {RUNAWAY_SKILL})
                        prov["nominal_skill_budget"] = costs.cost([s["id"] for s in b["skills"]], is_unique)[0]
                        if ceilings and prov["nominal_skill_budget"] > ceilings["skill_cost"]:
                            # Same trimming as direct candidates, by prevalence in the Front build's source pool.
                            pool = {"card": by_card[(card, "front")], "chara": by_chara[(chara, "front")],
                                    "pooled": by_style["front"]}[prov["template_source"]]
                            prev = target(pool, a.min_share)[4]
                            kit = [(x["id"], x["level"]) for x in b["skills"]]
                            kit, cut, cost, _ = trim(kit, {unique_of(card, names), RUNAWAY_SKILL}, prev)
                            b["skills"] = [{"id": x, "level": l} for x, l in sorted(kit)]
                            prov["removed_skills"] = sorted(set(prov["removed_skills"]) | set(cut))
                            prov["nominal_skill_budget"] = cost
                        if ceilings and prov["nominal_skill_budget"] > ceilings["skill_cost"]:
                            got = None
                            flags.append("front_derived_runaway_over_skill_ceiling")
                        else:
                            got = (b, prov)
                            method = "front_derived"
                            flags.append("synthetic_front_derived_runaway")
            else:
                got = make(card, chara, style, style, None, uniq_level, False)
                method = None
            if got is None:
                apt_row = names["card"].get(str(card))
                eligible = (style == "runaway" or bool(by_card[key]) or bool(by_chara[(chara, style)])
                            or (apt_row and apt_row[8 + STYLE_APT_INDEX[style]] >= B))
                if not eligible:
                    continue  # not a role of this outfit (base aptitude below B and no logged builds)
                row.update({"legality_status": "unsupported", "template_source": None,
                            "imputation_method": None, "uncertainty_flags": flags + ["no_candidate"]})
                manifest.append(row)
                continue
            b, prov = got
            out[style] = got
            src_own = prov["source_card_id"] == card and prov["source_style"] == style
            if method is None:
                method = {"card": "direct", "chara": "same_character", "pooled": "same_style_pool"}[
                    prov["template_source"]]
            if prov["template_source"] != "card" or method == "front_derived":
                flags.append("synthetic_joint_profile")
            if prov["missing_target_skills"]:
                flags.append("anchor_lacks_target_skills")
            if prov["skills_without_cost"]:
                flags.append("skill_cost_unknown")
            if prov["unknown_to_engine"]:
                flags.append("skills_unknown_to_engine_dropped")
            row.update(prov)
            row.update({"imputation_method": method,
                        "stats": {k: b[k] for k in STATS}, "aptitudes": {k: b[k] for k in APTS},
                        "skills": [s["id"] for s in b["skills"]],
                        "legality_status": ("observed_joint_profile" if src_own and method != "front_derived"
                                            else "proxy_constrained_synthetic"),
                        "uncertainty_flags": flags})
            manifest.append(row)
        if not out:
            continue
        name = o["name"] + (f" ({o['title']})" if o.get("title") else "")
        roster.append({"name": name, "chara_id": chara, "card_id": card,
                       "builds": {s: b for s, (b, _) in out.items()}})

    json.dump(roster, open(a.out_roster, "w", encoding="utf-8"), ensure_ascii=False)
    summary = collections.Counter((r["legality_status"], r["support_classification"]) for r in manifest)
    doc = {"tool": "tools/build_roles.py", "meta": a.meta, "split_rule": split["rule"],
           "min_share": a.min_share, "kit": a.kit, "family": a.family, "min_n": MIN_N, "base_aptitude_min": B, "own_aptitudes": a.own_aptitudes,
           "training_records": len(train_raw), "holdout_records": len(hold_raw), "resources": resources,
           "ceilings": ceilings, "summary": {f"{k[0]}|{k[1]}": v for k, v in sorted(summary.items())},
           "roles": manifest}
    if boot is not None:
        doc["bootstrap"] = {"seed": a.bootstrap_seed, "group_draws": dict(sorted(boot.items()))}
    json.dump(doc, open(a.out_support, "w", encoding="utf-8"), indent=0, ensure_ascii=False)
    unsup = [r for r in manifest if r["legality_status"] == "unsupported"]
    print(f"{a.meta} {a.family} kit={a.kit} share={a.min_share}: {len(roster)} outfits, "
          f"{sum(len(u['builds']) for u in roster)} builds, {sum('runaway' in u['builds'] for u in roster)} Runaway-capable, "
          f"{len(unsup)} unsupported roles; train {len(train_raw)} records / {len(builds)} distinct; ceilings {ceilings}")
    for k, v in sorted(summary.items()):
        print(f"  {k[0]:28s} {k[1]:20s} {v}")


if __name__ == "__main__":
    main()
