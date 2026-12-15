#!/usr/bin/env python3
"""Build the Global draft roster, one entry per Drafter outfit (card), from GM build templates (D6).

Usage: python3 -I tools/build_roster.py <gm_out_dir> <out_roster.json>
           [--drafter-umas configs/draft5v5/drafter_umas.json] [--names data/names.json] [--db data/master_sim.db]

The Drafter treats each outfit as its own Uma (Sean 2026-12-15; Codex API audit: 119 IDs), so the roster is the
Drafter's outfit list and draft uniqueness is per outfit (card_id). Per outfit and style, the first that applies:
  1. gm-card:  the GM template of this outfit and style, when it rests on >= MIN_N logged builds;
  2. gm-chara: the GM template of the character and style (all its outfits), when it rests on >= MIN_N builds;
  3. pooled:   if the outfit's base aptitude for the style is >= B, the pooled GM template for the style.
Skills are then made the outfit's own: other outfits' unique skills and outfit-bound skills (9-digit ids of another
card) are dropped, the outfit's unique skill is added if missing (level: its GM mode, else the dropped unique's level,
else 4), and skills the engine data does not know are dropped (reported).
Runaway: only the Global Runaway Umas (RUNAWAY_UMAS, by character). The Runaway build is the outfit's Front build (the
harness appends skill 202051).
"""
import argparse, collections, csv, json, os, sqlite3, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from gm_templates import template  # noqa: E402

MIN_N = 3
RUNAWAY_UMAS = {1002: "Silence Suzuka", 1065: "Daitaku Helios", 1064: "Mejiro Palmer", 1066: "Twin Turbo"}
STYLE_APT_INDEX = {"front": 0, "pace": 1, "late": 2, "end": 3}  # nige, senko, sashi, oikomi
STYLES = ("front", "pace", "late", "end")
B = 6


def strip(b):
    return {k: v for k, v in b.items() if not k.startswith("_")}


def read_builds(path):
    out = []
    with open(path, encoding="utf-8") as fh:
        for r in csv.DictReader(fh):
            out.append({
                "chara_id": int(r["chara_id"]), "card_id": int(r["card_id"]), "style": r["style"],
                **{k: int(r[k]) for k in ("speed", "stamina", "pow", "guts", "wiz")},
                **{k: [int(x) for x in r[k].split()] for k in ("proper_distance", "proper_running_style", "proper_ground")},
                "skills": [tuple(int(x) for x in s.split(":")) for s in r["skills"].split()],
            })
    return out


def unique_of(card, names):
    row = names["card"].get(str(card))
    if row:
        return row[2]
    # Pattern of the engine data: card CCCCVV -> unique 1(VV-1)CCC1, e.g. 100101 -> 100011, 100102 -> 110011.
    chara, v = divmod(card, 100)
    return 100000 + (v - 1) * 10000 + (chara % 1000) * 10 + 1


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("gm_out")
    ap.add_argument("out")
    ap.add_argument("--drafter-umas", default="configs/draft5v5/drafter_umas.json")
    ap.add_argument("--names", default="data/names.json")
    ap.add_argument("--db", default="data/master_sim.db")
    a = ap.parse_args()
    names = json.load(open(a.names, encoding="utf-8"))
    outfits = json.load(open(a.drafter_umas, encoding="utf-8"))
    known = {r[0] for r in sqlite3.connect(a.db).execute("select id from skill_data")}
    pooled = json.load(open(os.path.join(a.gm_out, "gm_style_templates.json"), encoding="utf-8"))
    builds = read_builds(os.path.join(a.gm_out, "gm_builds.csv"))
    by_card, by_chara = collections.defaultdict(list), collections.defaultdict(list)
    for b in builds:
        by_card[(b["card_id"], b["style"])].append(b)
        by_chara[(b["chara_id"], b["style"])].append(b)
    all_uniques = {row[2] for row in names["card"].values()} | {unique_of(int(o["id"]), names) for o in outfits}

    def own_skills(skills, card, uniq_level_hint):
        uniq = unique_of(card, names)
        kept, dropped_uniq = [], None
        for s in skills:
            sid = s["id"]
            if sid in all_uniques and sid != uniq:
                dropped_uniq = s["level"]
                continue
            if sid >= 100_000_000 and sid // 1000 != card:
                continue
            kept.append(dict(s))
        if not any(s["id"] == uniq for s in kept):
            kept.append({"id": uniq, "level": uniq_level_hint or dropped_uniq or 4})
        unknown = [s["id"] for s in kept if s["id"] not in known]
        kept = sorted((s for s in kept if s["id"] in known), key=lambda s: s["id"])
        return kept, unknown

    roster, report, unknown_all = [], [], collections.defaultdict(set)
    for o in outfits:
        card = int(o["id"])
        chara = card // 100
        row = names["card"].get(str(card))
        apt = row[8:12] if row else None
        uniq = unique_of(card, names)
        lv = collections.Counter(l for b in builds if b["card_id"] == card for sid, l in b["skills"] if sid == uniq)
        uniq_level = lv.most_common(1)[0][0] if lv else None
        out, src = {}, {}
        for style in STYLES:
            if len(by_card[(card, style)]) >= MIN_N:
                t, s = template(by_card[(card, style)]), f"gm-card(n={len(by_card[(card, style)])})"
            elif len(by_chara[(chara, style)]) >= MIN_N:
                t, s = template(by_chara[(chara, style)]), f"gm-chara(n={len(by_chara[(chara, style)])})"
            elif apt and apt[STYLE_APT_INDEX[style]] >= B:
                t, s = strip(pooled[style]["all"]), "pooled"
            else:
                continue
            t["skills"], unk = own_skills(t["skills"], card, uniq_level)
            for u in unk:
                unknown_all[u].add(card)
            out[style], src[style] = t, s
        if chara in RUNAWAY_UMAS:
            if "front" not in out:
                t = strip(pooled["front"]["all"])
                t["skills"], _ = own_skills(t["skills"], card, uniq_level)
                out["front"], src["front"] = t, "pooled"
            out["runaway"] = json.loads(json.dumps(out["front"]))
            src["runaway"] = "front build"
        if not out:
            print(f"skip {card} {o['name']}: no build", file=sys.stderr)
            continue
        name = o["name"] + (f" ({o['title']})" if o.get("title") else "")
        roster.append({"name": name, "chara_id": chara, "card_id": card, "builds": out})
        report.append((card, name, src))
    json.dump(roster, open(a.out, "w", encoding="utf-8"), indent=1, ensure_ascii=False)
    for card, name, src in report:
        print(card, name, src)
    for sid, cards in sorted(unknown_all.items()):
        print(f"dropped skill {sid} (not in engine data) from {sorted(cards)}")
    print(f"{len(roster)} outfits ({len({u['chara_id'] for u in roster})} characters), "
          f"{sum(len(u['builds']) for u in roster)} builds, "
          f"{sum('runaway' in u['builds'] for u in roster)} Runaway-capable")


if __name__ == "__main__":
    main()
