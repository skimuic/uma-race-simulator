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

## Not yet decided (DESIGN.md)

The smoke config is a placeholder: skill-less builds, motivation 3, five hand-picked courses with CM conditions.
Before main runs, DESIGN.md needs: the Drafter map pool and conditions, role skill kits, motivation, whether the
full-spurt criterion is right for Runaways (in the smoke solver, skill-less Runaways never reach it on 2400 m+ even
at 1600 stamina), and a grid that fits the budget (see the PR notes).
