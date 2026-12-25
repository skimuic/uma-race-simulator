# Next-version tools (tuned builds, line-ups, picks)

Tools for the version after `prereg-v9`. The rules are in runaway-paper DESIGN.md §6.17.
Part A (`tune`) is frozen as `prereg-v10`. Part B (the other tools) gets its own tag once the tuned builds are locked.
Code: `src/draft/next.rs` (builds, scores) and `src/draft/warp.rs` (line-ups, picks, matches).

| Command | What it does | Needs |
|---|---|---|
| `next-plan CONFIG` | Races and seed ranges of every tool | |
| `tune CONFIG --out T` | Tunes every build, writes `T/tuned_config.json` | |
| `score T/tuned_config.json --out S` | Every realistic pick on every course | tuned config |
| `lineups T/tuned_config.json --out S` | Teams by Fronts and Runaways | tuned config |
| `warp T/tuned_config.json --out S` | What each top pick does to the other nine | `S/score` |
| `matches T/tuned_config.json --out S` | Matches drafted for, against and without each top pick | `S/score`, `S/warp` |

All take `--smoke`, `--pilot` or `--prereg-tag`, and `--resume`: a finished step or course is a file and is not run
again. A folder only accepts runs with the same config, binary and data. Output does not depend on the thread count.

## Configs

`tools/make_next_configs.py` writes `configs/draft5v5/next_{now,then}.json` from the v7 equal-build config, the training
part of the logs and `configs/draft5v5/drafted/` (`tools/drafted_weights.py`, Drafter API). `--runaway-builds` adds real
Runaway builds from a text file; the committed configs use 24 builds a player sent on 2026-12-24.

| | Now | Then | Source |
|---|---|---|---|
| Stat total | 5,736 | 5,300 | 90th percentile of logged training builds |
| Skill budget (SP) | 4,370 | 4,070 | 90th percentile |
| Lowest and highest value per stat | 1st and 99th percentile, all styles together | same | same builds |

## Builds (`tune`)

Every search races candidate builds against drafted opponents on the same seeds and keeps the one with the most points
for the runner. The starting build never drops out, and each round of a search uses new seeds.

1. Stat line, then the order in which shared skills are bought, per style, distance and surface; two rounds.
2. Dropped skills: each shared skill in the kit is taken out in turn; the removals that helped are then tested together.
3. Stamina per style and course, paid for by the other four stats.
4. Own skills per Uma, one swap from the starting set.
5. Stamina per Uma, style, distance and surface. This is where skills that cost or save stamina count.

Runaways have their own starting line and skill pool, from logged Runaway builds plus the Front pool, and are tuned as
the only Runaway in the race. Inherited uniques stay the v7 per-map picks.

**Realistic picks.** `stat_override.aptitude_total` = 4: distance, surface and style share four grades of raise, the one
closest to A first. A pick that needs more to reach A in all three is not eligible on that map. A few rarely picked dirt
courses have too few eligible picks for a full field; the rest of the field is then filled with ineligible ones
(`past_limit_share` in the line-up files).

## Line-ups (`lineups`)

A team is written as Runaways-Fronts-Paces-Late/Ends. Four runners with 0 to 3 Fronts get one open seat. Team A fills
it with a Pace (the comparison), a Runaway, one more Front or a Late/End; team B with a Pace or its own Runaway. Eight
more types give team A two Runaways: 136 types. All types of a race share the same drawn runners, and a team keeps its
Runaway whatever the other team fields. The three outfits drawn as Runaways therefore never sit in another seat.
`COURSE.csv` holds team A's points per race as counts (`a0`-`a7`), from which match win rates follow;
`COURSE_styles.csv` holds every style's points, wins, pace-up, position and stamina.

## Picks (`score`, `warp`, `matches`)

`score` gives every realistic pick a first pass, and the best four of each style a second one on new seeds.

`picks.csv` lists the tested picks: for each of the five styles, the best two over the whole pool and the best two on
their own best courses (10% of the course weight), so a pick that is only good on a few maps is tested too.

`warp` puts each pick into the seat of a drafted runner. The other nine are drawn as players draft them, other top
picks included. The Drafter rates come from a season without the Runaway skill, so the first drawn outfit that scores
better as a Runaway on that course runs as one: at most one per field. `COURSE.csv` has the change per runner of each
other style (and of Lates and Ends together); `COURSE_fronts.csv` has the pick by Front count.

`matches` replays the same drafts in six ways: without special treatment (`plain`), with A's maps chosen for the pick
(`maps_for_it`), also answered by B's maps, map veto and picks (`_answered`), pre-banned (`_banned`) or vetoed after it
was picked (`_vetoed`). Both teams may draft a Runaway, for example as the answer to one, but at most one each,
because `score` only knows a lone Runaway's worth. `matches_summary.csv` holds win rates and the paired differences.

## Measures

`pace_up_m`: metres run in pace-up mode. `pace_up_ex_m`: metres in the stronger mode that starts when a style that
belongs behind is ahead. `at_mark_m`: distance run at a fixed clock time near the end of position keeping, comparable
between races with the same seed. `behind_leader_m`: gap to the leader when the leader starts the last third.

## Limits

- The inherited uniques were picked with the v7 builds, not the tuned ones.
- Builds are tuned for one race against drafted opponents, not for a team or against two Runaways.
- In a match every runner keeps the build of the match's main distance on all maps.
- Goddess blessings are not in `matches`. The tiebreaker is drawn with the Drafter weights.
- Season 3 rates come from a season in which Runaways were banned.
- The drafted value of a pick comes from `score`, so both sides know the strengths exactly.
