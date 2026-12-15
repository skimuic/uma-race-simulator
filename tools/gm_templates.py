#!/usr/bin/env python3
"""Build Grandmasters build templates from saved race logs (D6).

Usage (run with -I; the logs are untrusted data):
    python3 -I tools/gm_templates.py <logs_dir> <out_dir> [--names data/names.json]

Reads every *.json saved race under logs_dir (the format `compare` reads), drops
re-saved duplicates (same randomSeed, course and card ids) and 18-runner races,
and writes to out_dir:

  gm_races.csv       one row per unique race: file, date, course, distance, ground,
                     weather, ground condition, Nige count, Runaway count
  gm_builds.csv      one row per real runner (empty-slot fillers with card 0 are left out): race file, chara, card, style, stats,
                     aptitudes, skill ids, finish order. Trainer names are not written.
  gm_roster.json     draft-sim roster entries (draftsim RosterUma schema): one per
                     chara, one build per style seen. Stats are medians over that
                     chara and style; aptitudes are modes; skills are those held by
                     at least half of the builds, at their modal level.
  gm_style_templates.json  the same, pooled over all charas, per style and per
                     distance band (short/mile/middle/long), for Umas with too few logs.

Style codes in the logs: 1 Nige, 2 Senko, 3 Sashi, 4 Oikomi. A Nige runner that holds
skill 202051 is a Runaway; the roster records it under "runaway" and also keeps a
"front" build (the same build without 202051) so the ban arm can use it.
"""
import argparse
import collections
import csv
import glob
import json
import os
import statistics

RUNAWAY_SKILL = 202051
STYLE = {1: "front", 2: "pace", 3: "late", 4: "end"}


def band(distance):
    if distance <= 1400:
        return "short"
    if distance <= 1800:
        return "mile"
    if distance <= 2400:
        return "middle"
    return "long"


def load(logs_dir):
    seen, races = set(), []
    for f in sorted(glob.glob(os.path.join(logs_dir, "*.json"))):
        with open(f, encoding="utf-8") as fh:
            j = json.load(fh)
        horses = j.get("raceHorse") or []
        sig = (j.get("randomSeed"), j["raceCourseSet"]["id"],
               tuple(h["responseHorseData"]["card_id"] for h in horses))
        if sig in seen:
            continue
        seen.add(sig)
        races.append((os.path.basename(f), j))
    return races


def template(builds, min_share=0.5):
    """Median stats, modal aptitudes, and skills held by >= min_share of builds."""
    med = lambda k: int(round(statistics.median(b[k] for b in builds)))
    mode = lambda k: collections.Counter(tuple(b[k]) for b in builds).most_common(1)[0][0]
    held = collections.Counter()
    levels = collections.defaultdict(collections.Counter)
    for b in builds:
        for sid, lvl in b["skills"]:
            held[sid] += 1
            levels[sid][lvl] += 1
    skills = [{"id": sid, "level": levels[sid].most_common(1)[0][0]}
              for sid, n in sorted(held.items()) if n >= min_share * len(builds) and sid != RUNAWAY_SKILL]
    return {
        "speed": med("speed"), "stamina": med("stamina"), "pow": med("pow"),
        "guts": med("guts"), "wiz": med("wiz"),
        "proper_distance": list(mode("proper_distance")),
        "proper_running_style": list(mode("proper_running_style")),
        "proper_ground": list(mode("proper_ground")),
        "skills": skills,
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("logs_dir")
    ap.add_argument("out_dir")
    ap.add_argument("--names", default="data/names.json")
    a = ap.parse_args()
    names = {}
    if os.path.exists(a.names):
        with open(a.names, encoding="utf-8") as fh:
            names = json.load(fh).get("chara", {})
    os.makedirs(a.out_dir, exist_ok=True)

    races = [(f, j) for f, j in load(a.logs_dir) if len(j["raceHorse"]) == 10]
    runners = []
    with open(os.path.join(a.out_dir, "gm_races.csv"), "w", newline="", encoding="utf-8") as fh:
        w = csv.writer(fh)
        w.writerow(["file", "date", "course_id", "distance", "ground", "weather",
                    "ground_condition", "season", "nige", "runaways", "fillers"])
        for f, j in races:
            rcs = j["raceCourseSet"]
            nige = runaways = 0
            for h in j["raceHorse"]:
                r = h["responseHorseData"]
                skills = [(s["skill_id"], s["level"]) for s in r["skill_array"]]
                is_rw = r["running_style"] == 1 and any(s == RUNAWAY_SKILL for s, _ in skills)
                nige += r["running_style"] == 1
                runaways += is_rw
                if r["card_id"] == 0:  # empty room slot filled by a stock 1000-stat runner
                    continue
                runners.append({
                    "file": f, "distance": rcs["distance"], "course_id": rcs["id"],
                    "chara_id": r["chara_id"], "card_id": r["card_id"],
                    "style": "runaway" if is_rw else STYLE[r["running_style"]],
                    "speed": r["speed"], "stamina": r["stamina"], "pow": r["pow"],
                    "guts": r["guts"], "wiz": r["wiz"],
                    "proper_distance": [r["proper_distance_short"], r["proper_distance_mile"],
                                        r["proper_distance_middle"], r["proper_distance_long"]],
                    "proper_running_style": [r["proper_running_style_nige"], r["proper_running_style_senko"],
                                             r["proper_running_style_sashi"], r["proper_running_style_oikomi"]],
                    "proper_ground": [r["proper_ground_turf"], r["proper_ground_dirt"]],
                    "motivation": r["motivation"], "skills": skills,
                    "finish_order": h["finishOrder"],
                })
            fillers = sum(h["responseHorseData"]["card_id"] == 0 for h in j["raceHorse"])
            w.writerow([f, f.rsplit("-", 1)[1][:8], rcs["id"], rcs["distance"], rcs["ground"],
                        j["weather"], j["groundCondition"], j["season"], nige, runaways, fillers])

    with open(os.path.join(a.out_dir, "gm_builds.csv"), "w", newline="", encoding="utf-8") as fh:
        cols = ["file", "course_id", "distance", "chara_id", "card_id", "style", "speed", "stamina",
                "pow", "guts", "wiz", "proper_distance", "proper_running_style", "proper_ground",
                "motivation", "skills", "finish_order"]
        w = csv.writer(fh)
        w.writerow(cols)
        for r in runners:
            row = dict(r)
            for k in ("proper_distance", "proper_running_style", "proper_ground"):
                row[k] = " ".join(map(str, r[k]))
            row["skills"] = " ".join(f"{s}:{l}" for s, l in r["skills"])
            w.writerow([row[c] for c in cols])

    # Per chara + style.
    by = collections.defaultdict(list)
    cards = collections.defaultdict(collections.Counter)
    for r in runners:
        by[(r["chara_id"], r["style"])].append(r)
        cards[r["chara_id"]][r["card_id"]] += 1
    roster = []
    for chara in sorted(cards):
        builds = {}
        for style in ("runaway", "front", "pace", "late", "end"):
            bs = by.get((chara, style))
            if bs:
                builds[style] = template(bs)
                builds[style]["_n"] = len(bs)
        if "runaway" in builds and "front" not in builds:
            builds["front"] = {k: v for k, v in builds["runaway"].items()}
        roster.append({"name": names.get(str(chara), str(chara)), "chara_id": chara,
                       "card_id": cards[chara].most_common(1)[0][0], "builds": builds})
    with open(os.path.join(a.out_dir, "gm_roster.json"), "w", encoding="utf-8") as fh:
        json.dump(roster, fh, indent=1, ensure_ascii=False)

    # Pooled per style and distance band.
    pooled = collections.defaultdict(list)
    for r in runners:
        pooled[(r["style"], band(r["distance"]))].append(r)
        pooled[(r["style"], "all")].append(r)
    out = {}
    for (style, b), bs in sorted(pooled.items()):
        t = template(bs)
        t["_n"] = len(bs)
        out.setdefault(style, {})[b] = t
    with open(os.path.join(a.out_dir, "gm_style_templates.json"), "w", encoding="utf-8") as fh:
        json.dump(out, fh, indent=1)

    print(f"races {len(races)}, runners {len(runners)}, charas {len(cards)}, "
          f"chara x style builds {sum(len(u['builds']) for u in roster)}")


if __name__ == "__main__":
    main()
