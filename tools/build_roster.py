#!/usr/bin/env python3
"""Build the Global draft roster from GM build templates (D6).

Usage: python3 -I tools/build_roster.py <gm_out_dir> <out_roster.json> [--names data/names.json]

Inputs: gm_roster.json and gm_style_templates.json from tools/gm_templates.py.
Roster = every character with a Global card in names.json, plus any character seen in the GM logs.
Per character and style:
  - the GM template for that character and style when it rests on >= MIN_N logged builds;
  - else, if the character's best base aptitude for that style is >= B, the pooled GM template for the style
    (distance band "all"), with the character's id;
  - Runaway: only for the Global Runaway Umas (RUNAWAY_UMAS). Their Runaway build is their Front build (the harness
    appends skill 202051), so Runaway vs Front differs only by the skill. The GM logs hold Runaway builds for Helios
    alone (11 races, Dec 4-5), too few and too narrow to use.
Aptitudes in pooled builds are the GM modes (trained umas reach A through inheritance).
"""
import argparse, json, os

MIN_N = 3
RUNAWAY_UMAS = {1002: "Silence Suzuka", 1065: "Daitaku Helios", 1064: "Mejiro Palmer", 1066: "Twin Turbo"}
STYLE_APT_INDEX = {"front": 0, "pace": 1, "late": 2, "end": 3}  # nige, senko, sashi, oikomi
B = 6


def strip(b):
    return {k: v for k, v in b.items() if not k.startswith("_")}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("gm_out")
    ap.add_argument("out")
    ap.add_argument("--names", default="data/names.json")
    a = ap.parse_args()
    names = json.load(open(a.names, encoding="utf-8"))
    gm = {u["chara_id"]: u for u in json.load(open(os.path.join(a.gm_out, "gm_roster.json"), encoding="utf-8"))}
    pooled = json.load(open(os.path.join(a.gm_out, "gm_style_templates.json"), encoding="utf-8"))
    # Base style aptitudes per character: the best over its Global cards.
    base = {}
    first_card = {}
    for cid, row in sorted(names["card"].items()):
        chara = row[1]
        apt = row[8:12]
        base[chara] = [max(x, y) for x, y in zip(base.get(chara, [0] * 4), apt)]
        first_card.setdefault(chara, int(cid))
    charas = sorted(set(base) | set(gm))
    roster, report = [], []
    for chara in charas:
        name = names["chara"].get(str(chara)) or gm.get(chara, {}).get("name", str(chara))
        g = gm.get(chara, {"builds": {}})
        builds, src = {}, {}
        for style in ("front", "pace", "late", "end"):
            b = g["builds"].get(style)
            if b and b["_n"] >= MIN_N:
                builds[style], src[style] = strip(b), f"gm(n={b['_n']})"
            elif chara in base and base[chara][STYLE_APT_INDEX[style]] >= B:
                builds[style], src[style] = strip(pooled[style]["all"]), "pooled"
        if chara in RUNAWAY_UMAS:
            if "front" in builds:
                builds["runaway"], src["runaway"] = dict(builds["front"]), "front build"
            else:
                builds["front"] = strip(pooled["front"]["all"])
                builds["runaway"], src["front"], src["runaway"] = dict(builds["front"]), "pooled", "front build (pooled)"
        if not builds:
            continue
        card = g.get("card_id") or first_card.get(chara)
        roster.append({"name": name, "chara_id": chara, "card_id": card, "builds": builds})
        report.append((name, src))
    json.dump(roster, open(a.out, "w", encoding="utf-8"), indent=1, ensure_ascii=False)
    for name, src in report:
        print(name, src)
    print(f"{len(roster)} Umas, {sum(len(u['builds']) for u in roster)} builds, "
          f"{sum('runaway' in u['builds'] for u in roster)} Runaway-capable")


if __name__ == "__main__":
    main()
