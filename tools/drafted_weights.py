#!/usr/bin/env python3
"""How often each Uma and style is drafted, by distance and surface, for the next version's realistic opponents.

Usage:
    python3 -I tools/drafted_weights.py now OUT.json --style front=F.json pace=P.json late=L.json end=E.json
    python3 -I tools/drafted_weights.py then OUT.json --all S2.json --logs gm_builds.csv

Inputs are answers of GET drafter-api.uma.guide/api/stats/umas?season=ID&mode=ranked (Season 3 also with
&runningStyle=front|pace|late|end, which gives the games of each Uma on each course in that style).
Now: Season 3 games by Uma, style and course. Then: Season 2 records no styles, so an Uma's games are split by the
styles its logged Then builds run (entries of GM_BUILDS); an Uma with no log goes to its best base style.

Output: {"style_mix": {style: share}, "cells": {"<distance 0-3>-<turf|dirt>": {card: {style: weight}}}}. A cell weight is
its own runner-races plus PRIOR runner-races spread by the season's overall shares, so thin cells (dirt sprints have
about 20 runner-races) lean on the whole season. The Then mix comes from the same split games.
"""
import argparse
import collections
import csv
import json

STYLES = ("front", "pace", "late", "end")
PRIOR = 200


def cat(d):
    return 0 if d <= 1400 else 1 if d <= 1800 else 2 if d <= 2400 else 3


def rows(path):
    with open(path, encoding="utf-8") as fh:
        for e in json.load(fh)["umaTrackDistanceEntries"]:
            yield int(e["umaId"]), f"{cat(e['distance'])}-{e['surface'].lower()}", e["games"]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("meta", choices=("now", "then"))
    ap.add_argument("out")
    ap.add_argument("--style", nargs="+", default=[])
    ap.add_argument("--all")
    ap.add_argument("--logs")
    ap.add_argument("--names", default="data/names.json")
    a = ap.parse_args()
    games = collections.defaultdict(collections.Counter)  # cell -> (card, style) -> runner-races
    if a.meta == "now":
        files = dict(x.split("=", 1) for x in a.style)
        assert set(files) == set(STYLES), "need one file per style"
        for st, p in files.items():
            for card, cell, n in rows(p):
                games[cell][(card, st)] += n
    else:
        base = json.load(open(a.names, encoding="utf-8"))["card"]
        logged = collections.defaultdict(collections.Counter)
        with open(a.logs, encoding="utf-8") as fh:
            for r in csv.DictReader(fh):
                logged[int(r["card_id"])]["front" if r["style"] == "runaway" else r["style"]] += 1
        for card, cell, n in rows(a.all):
            split = logged.get(card)
            if not split:
                g = base[str(card)][8:12]
                split = {STYLES[g.index(max(g))]: 1}
            for st, k in split.items():
                games[cell][(card, st)] += n * k / sum(split.values())
    total = collections.Counter()
    for c in games.values():
        total.update(c)
    every = sum(total.values())
    mix = {st: sum(v for (_, s), v in total.items() if s == st) / every for st in STYLES}
    out = {"meta": a.meta, "runner_races": every, "prior": PRIOR,
           "style_mix": {k: round(v, 5) for k, v in mix.items()}, "cells": {}}
    for cell in [f"{d}-{s}" for s in ("turf", "dirt") for d in range(4)]:
        w = collections.defaultdict(dict)
        for (card, st), v in sorted(total.items()):
            w[str(card)][st] = round(games[cell][(card, st)] + PRIOR * v / every, 4)
        out["cells"][cell] = w
    with open(a.out, "w", encoding="utf-8") as fh:
        json.dump(out, fh, indent=1, sort_keys=True)
        fh.write("\n")
    print(a.meta, round(every), "runner-races", out["style_mix"], {c: round(sum(g.values())) for c, g in sorted(games.items())})


if __name__ == "__main__":
    main()
