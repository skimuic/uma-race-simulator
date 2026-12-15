# draft5v5: Uma Drafter 5v5 harness (Runaway paper)

Harness for the Runaway paper (skimuic/runaway-paper, DESIGN.md). It builds 10-runner races, runs the engine
unchanged, and writes raw per-runner CSVs plus summaries. Code: `src/draft/`, CLI: `src/bin/draft5v5.rs`,
example config: `configs/draft5v5/smoke.json`.

## Rules modelled

- 10 runners per race, 5 per team (team A = slots 0-4, team B = slots 5-9). Engine `team_id` is 0 for everyone
  (room match: no team-stadium team skills).
- Points 4 / 2 / 1 for 1st / 2nd / 3rd, 7 per race. A match plays races in `course_order` until a team reaches 25,
  at most 7 races. With 7 points a race, a team always reaches 25 by race 7 and never both in the same race (tested).
- A Runaway is a Front Runner (Nige) holding the Runaway skill (202051). The harness appends that skill to the
  Runaway build; a Front build may not hold it. Tests check the engine runs exactly the Runaways as Oonige.
- Arms: without the ban there is no Runaway limit (0-5 per team, `max_runaways_per_team` can lower it); the ban arm
  (`runaway_ban: true`) allows none. Arms only filter comps: a comp pair present in both arms runs the same races.
- Spot struggle entry gap is a switch: `spot_struggle_entry` in the config or `--spot-entry` on the command line.
  `game_data` (default) uses `race_paramdefine.json` (`CompeteTop.DistanceGap1` = 3.75 m; exit gap
  `DistanceGap2` = 5 m), `3.75` or `5` force the entry gap. Nothing else in the engine changes.
- Lineups are fixed for a whole match (one build per style, same comp every race). Real players may swap the
  sixth drafted Uma in; not modelled.

## Seeds and pairing

`race_key(base_seed, tag, i, j, 0)` is a SplitMix64 chain (`src/draft/run.rs`):

- race mode: `tag = 0x52414345`, `i` = course index in `courses`, `j` = rep;
- match mode: `tag = 0x4D415443`, `i` = match number, `j` = race number - 1;
- stamina solver: `tag = 0x5354414D`, `i` = course index, `j` = rep.

The engine seed is `(key >> 33) & 0x7fffffff`. The gate draw (which slot gets which gate) is a Fisher-Yates
shuffle driven by SplitMix64 from the same key. Neither depends on the comps or the arm, so every comp pair sees the
same seeds and gate draws: differences between cells are paired. `Comp::slots` orders Runaways first, so the
Runaway-to-Front counterfactual (`with_runaway_as_front`) changes slot 0's style and nothing else, gate included.
Popularity is set to the gate number (no favourite).

Output is byte-identical for any `--threads` (tested).

## Commands

```sh
cargo build --release --bin draft5v5
B=target/release/draft5v5
$B plan    configs/draft5v5/smoke.json                     # counts only
$B run     configs/draft5v5/smoke.json --out out/smoke --smoke [--spot-entry 5]
$B stamina configs/draft5v5/smoke.json --out out/stamina   # per course x style stamina thresholds
```

`run` refuses without `--smoke` (capped at 50,000 races) or `--prereg-tag TAG`. Main runs pass the frozen design
tag (`prereg-v1`), which goes into every file header.

## Output files

Every CSV starts with `# key=value` metadata lines (engine commit and dirty flag, data label and file hashes, era,
spot struggle gaps, rules, seed scheme, config hash, design tag), then one header row. Read with
`pandas.read_csv(path, comment="#")`. The run directory also holds `config.json` (the exact config) and
`provenance.txt`.

| File | One row per | Key columns |
|---|---|---|
| `race_runners.csv` | runner per single race | `arm, course, course_set_id, comp_a, comp_b, rep, race_key, seed` + runner columns |
| `race_summary.csv` | (arm, course, comp_a, comp_b) | harness's own aggregates, to check against |
| `match_runners.csv` | runner per match race | `arm, comp_a, comp_b, match, race_no, course, course_set_id, race_key, seed` + runner columns |
| `matches.csv` | match | `races_played, points_a, points_b, winner (A/B/draw), reached_target` |
| `match_summary.csv` | (arm, comp_a, comp_b) | harness's own aggregates |
| `stamina.csv` | (course, style) | lowest stamina meeting the target share, or `none` |

Runner columns: `team` (A/B), `slot` (0-9), `style` (runaway/front/pace/late/end), `engine_oonige` (1 if the engine
ran it as Runaway), `gate` (1-10), `place` (1-10), `points`, `finish_time` (scaled, s), `hp_at_goal`, `max_hp`,
`hp_empty` (ran out of HP), `last_spurt_result` (engine flag: 1 full spurt, 2 spurt at a reduced plan, 4/8 none),
`full_spurt` (= result 1), `spot_struggle_count`, `spot_struggle_time` (s), `rushed_time` (s), `start_delay` (s).

Comp codes: `R{n}F{n}P{n}L{n}E{n}` = Runaway, Front, Pace, Late, End counts.

### Recomputing the headline numbers

Everything in the summaries can be recomputed from the runner files alone:

- race team points: sum `points` by (`arm, course, comp_a, comp_b, rep`) and `team`; always 7 per race;
- `p_first_a`: share of races whose `place == 1` runner is on team A;
- Runaway marginal value: for a comp X with a Runaway, `points_a(X, Y) - points_a(X', Y)` where X' is X with one R
  turned into F, matched on (`arm, course, comp_b, rep`) (same `race_key`);
- matches: sum points per (`arm, comp_a, comp_b, match, race_no`), accumulate in `race_no` order; the match ends
  at the first race where a team reaches 25, so no race rows exist after that one.

`summaries_recompute_from_raw_rows` in `src/draft/tests.rs` does this in Rust as a check.

## Stamina solver

For each course and style: the lowest stamina on `min, min+step, ..., max` at which at least `target_share` of that
style's runners reach full spurt (`last_spurt_result == 1`) without running out of HP. The field is `field` for both
teams (a style missing from it replaces team A's slot 0); runners of the tested style get the candidate stamina,
everyone else `others_stamina`. Paste the results into the builds' `stamina_by_course`.

## Full draft sim (`draft5v5 draft`)

`src/draft/draftsim.rs`, example config `configs/draft5v5/draft_smoke.json` (placeholder roster and builds).

```sh
$B draft-plan configs/draft5v5/draft_smoke.json
$B draft      configs/draft5v5/draft_smoke.json --out out/draft --smoke
```

Each match: goddess draw, tiebreaker, map picks and vetoes, Uma pre-bans, snake picks, Uma vetoes, final picks, a
fixed 5-of-6 lineup with one build per Uma for the whole match, then races until a team reaches 25.

Rules, with source:

| Rule | Setting | Source |
|---|---|---|
| Umas per team / players | 6 / 5, one benched for the whole match | author; Drafter settings screenshot |
| Duplicates | none: a character banned, picked or vetoed is gone for both teams | author ("Allow duplicates" off) |
| Runaway | only Umas with a `runaway` build can run it; ban arm runs them as Fronts without the skill | author |
| Pre-bans | format arms: `2ban` = 2 each, 2-1-2-1 (ranked default); `3ban` = 3 each, 2-1-1-2-2-1 | author + screenshot |
| Picks | snake 1-2-2-1-1-2-2-1-1-2, then one veto each (1 then 2), then 2 final picks each | uma.guide; final-pick order 2-1-1-2 is an **assumption** |
| Map picks / vetoes | 4 picks each alternating from Team 1, then one veto each (1 then 2) of the other's picks | counts: screenshot; order is an **assumption** |
| Map limits | max 3 Dirt and max 2 per distance category, per team over its own picks | screenshot; "per team" is an **assumption** |
| Goddess | one per match, uniform over Barb / Arabian / Turk | blessing on in ranked; uniform draw is an **assumption** |
| Barb | every race Sunny and Firm | uma.guide |
| Arabian | +1 to the tiebreaker's distance limit (+1 Dirt if it is Dirt), both teams | uma.guide |
| Turk | three tiebreaker candidates, each team bans one blind, tiebreaker drawn from the rest | uma.guide |
| Race order | T1 pick 1, T2 pick 1, T1 pick 2, ... tiebreaker last | tiebreaker last: uma.guide; the rest is an **assumption** |
| Team 1 | the two policies alternate Team 1 every match (balanced; same as a random draw on average) | author didn't say: **assumption** |

All of these are config (`formats`, `goddesses`, `draft`, `map_rules`).

Drafters (`policies`): `uma: random` picks uniformly among legal moves (the no-strategy baseline); `uma: greedy`
values each Uma by its best allowed style summed over the match's maps, from a calibration table
(`value_table.csv`: mean points per race of each Uma-style on each map, split by how many other Runaways ran, from
`races_per_map` races of random distinct Umas). Greedy bans and picks the highest-valued available Uma, vetoes the
opponent's highest-valued pick and chooses the lineup (bench and styles) that maximises summed value. `map: random`,
`pro_runaway` (pick maps where the best Runaway gains most over the average non-Runaway, veto the reverse) or
`anti_runaway`. Greedy is a heuristic, not an equilibrium: it shows whether Runaway gets picked or banned under a
plain value rule, and the composition grid stays the tool for equilibrium questions.

Outputs: `value_table.csv`, `draft_actions.csv` (every draft step), `draft_runners.csv` (runner rows, with `uma`),
`draft_matches.csv` (goddess, maps, lineups, Runaway counts, result), `draft_summary.csv`. Seeds: draft decisions
use `race_key(base_seed, 0x44524654, matchup, match)`, races `race_key(base_seed, 0x44525243, match, race-1)`, value
table `race_key(base_seed, 0x56414C55, map, rep)`; all independent of arm and format, so arms are paired.

## GM build templates from race logs (D6)

`python3 -I tools/gm_templates.py <logs_dir> <out_dir>` reads saved-race JSON logs (the files
`compare` reads), drops re-saved duplicates and 18-runner races, leaves out empty-slot fillers
(card 0, all stats 1000), and writes `gm_races.csv`, `gm_builds.csv` (no trainer names),
`gm_roster.json` (draft-sim roster entries: median stats, modal aptitudes, skills held by at
least half the builds, per Uma and style, with `_n` = builds behind it) and
`gm_style_templates.json` (pooled per style and distance band). `_n` must be removed, and Umas
with thin logs filled from the pooled templates, before the roster goes into a config.

First run (Sean's GM Races folder, Dec 1-14 2026): 474 files, 466 unique races (464 with 10
runners), 4,616 real runner builds, 64 Umas, 90 Uma-style builds. Only 11 races hold a
Runaway (one each, all Daitaku Helios, Dec 4-5); none hold 2 or more. 246 races have 3+ Front
Runners. `compare --corpus` on all 466: 447 bit-exact; 4 panic on course 11504 (no
courseeventparam in the data); 15 diverge, 14 of them saved on Dec 14 (from frame 1, which
points at a game change that day) and 1 by one HP point late in the race.

Data limitation (red-team R-10): the Runaway ban was on in ranked, so Runaways could only be
played in Cluegi Clash. Multi-Runaway validation therefore needs Cluegi Clash logs, or custom
casual rooms with the ban turned off. Ranked GM logs cannot supply it.

## Map pool and Runaway Umas (Sean, 2026-12-15)

Map pool: every map in the Drafter pool, which Sean says is every Global course.
`configs/draft5v5/global_map_pool.json` lists 104 course sets: every course on GameTora's 14
Global tracks (10 JRA + Ooi, Kawasaki, Funabashi, Morioka) that has at least one race in the
2026-12-02 Global master data (69 turf, 35 dirt). Longchamp is left out (not a GameTora Global
track). Every course in Sean's GM logs is in the list. Morioka dirt 2000 (11504) has no
courseeventparam in the engine data, so 103 can run today. Weather, ground and season are
placeholders.

Runaway-capable Umas on Global: the Runaway skill comes from a career event, not a support
card. Global data has cards for Silence Suzuka, Daitaku Helios, Mejiro Palmer and Twin Turbo.
Tap Dance City and Katsuragi Ace get it in JP but have no Global card yet. GM logs give a
Runaway build only for Helios (11 races); Suzuka has a Front build (159); Palmer and Turbo
are absent and use the pooled Front template.

## Not yet decided (DESIGN.md)

The smoke config is a placeholder: skill-less builds, motivation 3, five hand-picked courses with CM conditions.
Before main runs, DESIGN.md needs: the Drafter map pool and conditions, role skill kits, motivation, whether the
full-spurt criterion is right for Runaways (in the smoke solver, skill-less Runaways never reach it on 2400 m+ even
at 1600 stamina), and a grid that fits the budget (see the PR notes).
