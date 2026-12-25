# draft5v5: Uma Drafter 5v5 harness (Runaway paper)

Harness for the Runaway paper (skimuic/runaway-paper, DESIGN.md). It builds 10-runner races, runs the engine
unchanged, and writes raw per-runner CSVs plus summaries. Code: `src/draft/`, CLI: `src/bin/draft5v5.rs`,
example config: `configs/draft5v5/smoke.json`. Tuned builds, line-ups and pick tests: `docs/next-version.md`.

## Rules modelled

- 10 runners per race, 5 per team (team A = slots 0-4, team B = slots 5-9). Engine `team_id` is 0 for everyone
  (room match: no team-stadium team skills).
- Points 4 / 2 / 1 for 1st / 2nd / 3rd, 7 per race. A match plays races in `course_order` until a team reaches 25,
  at most 7 races. With 7 points a race, a team always reaches 25 by race 7 and never both in the same race (tested).
- A Runaway is a Front Runner (Nige) holding the Runaway skill (202051). The harness appends that skill to the
  Runaway build; a Front build may not hold it. Tests check the engine runs exactly the Runaways as Oonige.
- Arms: without the ban there is no Runaway limit (0-5 per team, `max_runaways_per_team` can lower it); the ban arm
  (`runaway_ban: true`) allows none. Arms only filter comps: a comp pair present in both arms runs the same races.
  `max_runaways_per_race` caps both teams together: Drafter uniqueness is per costume ID and each Global Runaway Uma
  has one costume, so a match holds at most 4 Runaways now (3 in the Nov 22-24 pool; Codex Drafter API audit,
  2026-12-15). `smoke.json` sets 4 on the open arm.
- Spot struggle entry gap is a switch: `spot_struggle_entry` in the config or `--spot-entry` on the command line.
  `game_data` (default) uses `race_paramdefine.json` (`CompeteTop.DistanceGap1` = 3.75 m; exit gap
  `DistanceGap2` = 5 m), `3.75` or `5` force the entry gap. Nothing else in the engine changes.
- Lineups are fixed for a whole match (one build per style, same comp every race). Real players may swap the
  sixth drafted Uma in; not modelled.

## Seeds and pairing

Seeds are allocated, not hashed (A6b S-29, `src/draft/run.rs`): `alloc_key(base_seed, index)` puts
`permute31(index)` in the top 31 bits (a fixed-key 4-round Feistel permutation of [0, 2^31), so distinct indices
always give distinct engine seeds) and a SplitMix hash of (base_seed, index) in the low 33 bits (gate draw and
popularity). Each config lays its seed domains out as consecutive index ranges starting at `seed_offset`:

- `run`: `races` = course rank x race reps (shared by single races, counterfactuals and RNG interventions),
  `matches` = match x race number, `stamina` = course rank x rep;
- `draft`: `value_table` = replicate x map rank x race, `draft_races` = match x race number.

Course and map rank follow sorted `course_set_id`. `draft5v5 seeds <config> [--against other.json ...]` prints the
ranges and fails if two ranges overlap (inside one config or across configs) or run past 2^31. Every stage of the
main plan gets its own `seed_offset`. The engine seed is `(key >> 33) & 0x7fffffff`. The gate draw (which slot gets which gate) is a Fisher-Yates
shuffle driven by SplitMix64 from the same key. Neither depends on the comps or the arm, so every comp pair sees the
same seeds and gate draws: differences between cells are paired. `Comp::slots` orders Runaways first, so the
Runaway-to-Front counterfactual (`with_runaway_as_front`) changes the last Runaway slot (index R-1) and nothing else,
gate included (slot 0 only when R = 1). Popularity is an independent seeded permutation (tag `POPU`), not the gate.

**Event-level pairing (A5-02).** The game draws every random event from one shared stream, so a change to one runner
(for example removing its Runaway skill) shifts which draw every later event gets, for every runner. Paired seeds
therefore pair races, not events. Two analysis tools, neither of them the game:

- `rng_mode: per_horse` runs any `races`/`matches` block with one stream per horse (seeded from the race seed, the
  horse and a salt). Every draw happens inside some horse's update (tested: zero draws outside one); a change to one
  horse leaves the other horses' streams alone. Default is `shared` (the game, bit-exact with replays).
- `rng_interventions {reps, variants}` (DESIGN P2): per-horse mode, each race run as is (variant 0) and `variants`
  more times with only the Runaway horses' streams re-salted. Output `rng_intervention_runners.csv`
  (`...,rep,variant,...`): winner flips across variants come from Runaway draws and their knock-on effects.

An independent-seed sensitivity rerun is a second run with another `base_seed`.

**Match-level P2 (A6b S-11).** `match_rng_interventions {matches, variants}`: for each open-arm match cell holding a
Runaway, the race keys of all 7 races are drawn up front; each variant reruns the match in per-horse mode with only the
Runaways' streams re-salted, and each trajectory stops at 25 on its own. Outputs `match_rng_matches.csv`
(`...,match,variant,races_played,points_a,points_b,winner,reached_target,race_keys`) and `match_rng_runners.csv`.

**Draw log (A6b S-09).** `rng_interventions {..., draw_log: true}` writes `rng_draws.csv`: one row per random draw
(`stream, draw_index, phase, frame, recipient_slot, recipient_style, intervened`), where `phase` names the engine step
that drew it and `intervened` marks draws from a re-salted Runaway stream. Turning the log on does not change results
(GM replay compare unchanged: 447 match).

**Events (A5-13).** `races: {reps, events: true}` also writes `race_events.csv`
(`arm,course,comp_a,comp_b,rep,race_key,team,slot,style,kind,skill_id,start,end`): every runner's mode spans
(`pace_up`, `pace_down`, `pace_up_ex`, `speed_up`, `overtake`, `spot_struggle`, `duel`, `rushed`, `blocked`,
`downhill`, `conserve_power`) and skill effects (`skill` with its id). RNG draw indices are not exported.

**P1 counterfactuals (A5-03, A6b S-07).** `counterfactuals {reps, kinds}` runs every open-arm race cell holding a
Runaway once per kind with the same key: `base`; `skill_only_all` (alias `skill_only`) = every Runaway slot's exact
input minus skill 202051 (tested: nothing else differs; the engine then runs it as a plain Front Runner);
`front_build_all` (alias `front_build`) = the configured Front build in every Runaway slot; `skill_only_slot` and
`front_build_slot` change one Runaway slot at a time (one race per slot, `target_slot` column). Output
`counterfactual_runners.csv`. The third P1 counterfactual (best legal non-Runaway alternative) is a
character-level choice and comes from the draft sim.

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
tag (`prereg-v1`), which goes into every file header. Both `run` and `draft` refuse a config whose builds hold a skill
the engine data doesn't know (A6b S-20: every Dec 14 GM replay that diverged held such a skill).

**Chunked, resumable runs.** `run` and `draft` take `--chunks N`: the work is split into N contiguous chunks written
to `out/chunks/NNNN/` (via a `.tmp` rename, so a killed chunk is redone). `--resume` with the same N skips finished
chunks; `run_header.txt` (provenance plus N) must match, so a changed binary, data or config is refused. `--only A..B`
runs chunks A to B-1 only, to split one run across machines; copy every `chunks/NNNN/` into one folder and run once
more with `--resume` to merge. The merge happens only when no chunk is missing, and the merged files are byte for byte
the unchunked output (tested). Draft value tables are checkpointed in `out/tables/`.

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
- value lookups: `value_sources.csv` gives, per arm and other-Runaway count, how many greedy lookups used the exact
  cell, the pooled k >= 3 cells, the (variant, map) mean or the 0.7 default, plus an `all` row (A6b S-27);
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
| Duplicates | none: an outfit banned, picked or vetoed is gone for both teams; other outfits of the same character stay draftable | author ("Allow duplicates" off; outfits are different Umas, 2026-12-15) |
| Runaway | only Umas with a `runaway` build can run it; ban arm runs them as Fronts without the skill | author |
| Pre-bans | format arms: `2ban` = 2 each, 2-1-2-1 (ranked default, S3 API `preBanOrder`; **primary**: the Drafter developer's stated goal, 2026-12-15); `3ban` = 3 each, 2-1-1-2-2-1 snake. The snake is a **deliberate design choice** (author, 2026-12-15): the Nov 22-24 three-ban test recorded in the Drafter API used 2-1-2-1-2-1 | author + screenshot; Drafter API audit 2026-12-15 |
| Picks | snake 1-2-2-1-1-2-2-1-1-2, then one veto each, then final picks 2-1-1-2. Uma veto order: the code default is 1 then 2 (used by prereg v1-v5); Drafter runs **2 then 1** (audit, 23 drafts), so prereg-v6 configs set `draft.uma_steps` explicitly with Team 2 vetoing first | uma.guide; final order: author 2026-12-15; veto order: Drafter audit / red-team 2026-12-19 |
| Map picks / vetoes | 4 picks each alternating from Team 1, then Team 1 vetoes one of Team 2's picks, then Team 2 one of Team 1's | author's draft-review screenshot 2026-12-15 |
| Map limits | max 3 Dirt and max 2 per distance category, per team over its own picks | author 2026-12-15 (screenshot shows a team with 3 middles under Arabian) |
| Goddess | one per match, drawn once at the start, equal odds Barb / Arabian / Turk | author 2026-12-15 |
| Barb | every race Sunny and Firm | uma.guide |
| Arabian | `map_rules.arabian`: default `dirt_instead_of_distance` = only the tiebreaker's own category is raised, for both teams: a Dirt tiebreaker gives Dirt cap 4 and no distance change, a turf one +1 to its distance category. `distance_only` and `distance_and_dirt` stay as sensitivity switches (A5-11) | Drafter client code (Codex API audit 2026-12-15) |
| Tiebreaker draw | `tiebreaker_weights`: default = the client's `excludeDirtSprint: true` (Dirt <= 1400 m never drawn) and `dirtWeight: 0.5` (other Dirt maps half weight); Turk candidates are drawn the same way without replacement. Uniform sensitivity: `{"exclude_dirt_sprint": false, "dirt_weight": 1.0}`. The server's history balancing is not modelled | Drafter client defaults (audit); server side **unverified** |
| Turk | three tiebreaker candidates, each team bans one blind, tiebreaker drawn from the rest | uma.guide |
| Race order | T1 pick 1, T2 pick 1, T1 pick 2, ... tiebreaker last | author 2026-12-15 |
| Team 1 | `first_side: coin_flip` (default): seeded coin flip per (matchup, match), the same in every arm and format; Team 1 always picks first. `alternate` is a variance-reduction option | author 2026-12-15 |
| Conditions | `conditions`: each map's season, weather and ground per match drawn from weighted rows (same in every arm); empty = fixed per map. The Global configs use the client's draw: season uniform; weather given season (Spring 40/20/40/0, Summer 60/20/20/0, Fall 40/40/20/0, Winter 20/20/0/60 for Sunny/Cloudy/Rainy/Snowy); ground given weather (Sunny and Cloudy 50 Firm/50 Good, Rainy 50 Soft/50 Heavy, Snowy 50 Good/50 Soft), as 24 joint rows. Barb then sets Sunny and Firm and keeps the season. Engine ground codes 1-4 = Firm/Good/Soft/Heavy (checked against `_groundModifierParamTurf/Dirt`) | Drafter client code (audit); 18 non-Barb sampled S3 matches match it within 2 points |
| Roster | `roster_model` label in provenance: every player owns every Uma and build (no ownership model, A5-04). The roster is per outfit (card_id, 119 Drafter IDs): each outfit is its own Uma, so two outfits of one character can both be drafted, and bans, picks and value-table fields are unique per outfit. Each Runaway Uma has one outfit, so a match holds at most 4 Runaways | ownership: **assumption**, not checkable from the API; per-outfit: author 2026-12-15 + audit |

All of these are config (`formats`, `goddesses`, `draft`, `map_rules`).

Drafters (`policies`): `uma: random` picks uniformly among legal moves (the no-strategy baseline); `uma: greedy`
values each Uma by its best allowed style summed over the match's maps, from a calibration table
(`value_table.csv`: mean points per race of each Uma-style on each map, split by how many other Runaways ran, from
`races_per_map` races of random distinct Umas). Greedy bans and picks the highest-valued available Uma, vetoes the
opponent's highest-valued pick and chooses the lineup (bench and styles) that maximises summed value, counting the
opponent's Runaways from the opponent's own predicted lineup under its declared policy (A5-08). Ties go to a seeded
tie key, never to list order (Runaway sorts first in style order, A5-07); `draft_matches.csv` counts ties per match.
The table keeps other-Runaway counts 0..9 apart; a sparse cell falls back to the pooled 3+ cells (for k >= 3), then
the (variant, map) mean, then 0.7, and `value_sources.csv` counts each source per k (A5-06, A6b S-27).

Value-table design (A6b S-27). With `value_table.focal_per_stratum: N` the table is targeted: on each map, races cycle
through the Runaway counts whose races still feed an unfilled feasible (variant, k) cell; each slot takes the
least-sampled variant for the stratum it lands in (seeded ties), the Runaways split between teams within the per-team
cap; races stop when every feasible cell has N appearances, with `races_per_map` as the cap. A stratum is feasible
when the arm's per-team and per-race caps and the roster allow it (a Runaway outfit never faces itself, so a Runaway
outfit running Front sees at most 3 other Runaways). Without `focal_per_stratum` the legacy random fields are used.
`value_table.replicates: K` builds K independent tables on disjoint seed ranges; `policy_replicate` drives the
drafters and every replicate is written to `value_table.csv` (`replicate` column), so values can be checked out of
sample. `map_edge` (A6b S-28): `best_vs_best` (default, symmetric: best Runaway against best non-Runaway on the map)
or `best_vs_mean` (the older rule) decides `pro_runaway`/`anti_runaway` map preferences. Map preferences for
`pro_runaway`/`anti_runaway` come from one reference table, the first arm without the ban, in every arm
(`map_reference: common`, A5-05); `own_arm` makes them adaptive per arm, to be reported apart. `map: random`,
`pro_runaway` (pick maps where the best Runaway gains most over the average non-Runaway, veto the reverse) or
`anti_runaway`. Greedy is a heuristic, not an equilibrium: it shows whether Runaway gets picked or banned under a
plain value rule, and the composition grid stays the tool for equilibrium questions.

Outputs: `value_table.csv`, `draft_actions.csv` (every draft step), `draft_runners.csv` (runner rows, with `uma`),
`draft_matches.csv` (goddess, maps, lineups, Runaway counts, result), `draft_summary.csv`. Seeds: value-table
and draft races come from the allocated ranges above (`seeds` prints them); draft decisions use a seeded key per
(matchup, match). None depend on arm or format, so arms are paired.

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
2026-12-02 Global master data (68 turf, 36 dirt). Each entry carries its Uma Drafter map ID (`drafter_id`); all 104
match the Drafter ranked pool in the Codex API audit (2026-12-15) one to one. Longchamp is left out (not a GameTora Global
track). Every course in Sean's GM logs is in the list. Morioka dirt 2000 (11504) has no
courseeventparam in the engine data, so 103 can run today (it is in the Drafter pool). Weather, ground and season here
are placeholders; draft configs draw them per match.

Runaway-capable Umas on Global: the Runaway skill comes from a career event, not a support
card. Global data has cards for Silence Suzuka, Daitaku Helios, Mejiro Palmer and Twin Turbo.
Tap Dance City and Katsuragi Ace get it in JP but have no Global card yet. GM logs give a
Runaway build only for Helios (11 races); Suzuka has a Front build (159); Palmer and Turbo
are absent and use the pooled Front template.

## Pilot runs (before prereg-v1)

`--pilot` allows an uncapped run before the freeze, for the precision calibration DESIGN.md §3 asks for, and to test
the run package on the run machines. Every seed range of the config must start at or after `PILOT_SEED_BASE` = 2^30
(the top half of the index space; main stages are laid out below it), so pilot races never share seeds with main runs.
Outputs carry `design_tag=PILOT-calibration (pre-registration pilot, not paper results)`. Pilot results inform
precision only (standard errors, races needed); Runaway effect estimates from a pilot are not reported or used to
choose design settings. `configs/draft5v5/pilot_now.json`: the Global draft config at the A6b draft size (32,768
matches) with a targeted value table (256 focal appearances per stratum, 2 replicates).

## Running a main grid (pre-registration guard, A5-01)

`--prereg-tag prereg-v<N>` needs `prereg-v<N>.json`, looked up in `--prereg-dir`, then `./prereg`, then beside the
executable, then this repository's `prereg/` (A6b S-32). Fields: `tag`, `design_repo`, `design_commit` (40 hex),
`configs` ({file: fnv1a64 hex}), `engine_commit` (the binary must be built from it, clean), `data_manifest_fnv64` (the
data directory's hash), `allowed_overrides` (e.g. `"spot_entry=m5"`; any other command-line override is refused) and
`analysis_commit` (paper-repo commit, recorded). The run refuses unless the config's hash is listed, every listed
config sits beside it with its hash, and all of them together pass the seed-range audit. An option value may not
start with `-` (so `--prereg-tag --smoke` fails), `--smoke` and `--prereg-tag` exclude each other, and `--out` must be
new or empty. Provenance records the commit and dirty flag the binary was built from (`build.rs`), the commit checked
out at run time, the executable hash and a hash over every file in the data directory.

## Global configs

- `configs/draft5v5/global_roster.json` (`tools/build_roster.py`): 119 outfits (75 characters), 247 builds, from the
  Drafter outfit list `configs/draft5v5/drafter_umas.json` (Codex API audit). Per outfit and style: the GM template of
  that outfit (3+ logged builds), else of the character, else the pooled GM template when the outfit's base aptitude
  is B or better. Skills are made the outfit's own (its unique skill, no other outfit's unique or outfit-bound
  skills). Runaway (Suzuka, Helios, Palmer, Turbo) = the outfit's Front build plus skill 202051. Daiichi Ruby
  (108501) is newer than the engine data: its unique skill 100851 is unknown to the engine and is dropped.
- `configs/draft5v5/draft_global.json`: 103 runnable maps, that roster, the client's condition draw, both arms and formats,
  three matchups, 2,000 matches and 2,000 value-table races per map (580k races; sizes are placeholders until the
  pre-registration fixes them). `draft_global_smoke.json` is the same at smoke size.

## Then configs (Grand Live meta, A6b S-18)

- Source: the author's saved Room match logs, 690 files = 634 unique races, 2026-07-18 to 2026-11-23. `compare --corpus`
  on all of them with current data: 688 bit-exact, 1 diverges (2026-07-18), 1 panics (course 11504). So the engine data
  for Then is the current data: no skill value changed between 2026-07-03 and the end of Then. Evolved skills never
  appear in Then logs, so Then kits hold none. 8 races carry 2 Runaways (all 2026-08-24) and all 8 replay bit-exact.
- `configs/draft5v5/drafter_umas_then.json`: the Drafter outfits released on Global by 2026-11-30, a static
  end-of-Then roster (116 of 119). 94 appear in the Then logs. The other 25 were checked for release dates (ChatGPT R1,
  runaway-paper research/R1-outfit-dates-chatgpt.md): 22 were out by 2026-11-30, and Mr. C.B. (105701) and Twin Turbo
  (106601, 2026-12-01) and Daiichi Ruby (108501, 2026-12-14) were not. So Then has 3 Runaway-capable outfits
  (Suzuka, Helios, Palmer). Six outfits came out during Then (2026-07-27 to 11-21); the static roster includes them.
- `configs/draft5v5/then_roster.json`: `build_roster.py` on templates from the logs dated 2026-07-22 to 2026-11-30 only
  (575 files, 528 races; the DESIGN Then window), with the Then outfit list. 116 outfits, 246 builds. Outfits missing
  from the logs use the character's or the pooled template (same rule as the Now roster).
- `configs/draft5v5/draft_then.json`: `draft_global.json` with that roster; maps, conditions, arms and sizes unchanged
  (courses and field held fixed across metas, RQ0).

## Hold-out split and role builds (D1: S-34, S-13, S-15, S-16, build families)

`tools/holdout_split.py` writes `configs/draft5v5/holdout_split_v1.json`: within each era and mode, about 20% of
date groups go to the hold-out, chosen by SHA256("runaway-holdout-v1|" + group id) only. Command used:

    python3 -I tools/holdout_split.py configs/draft5v5/holdout_split_v1.json \
        then=GL_OUT:20260722..20261130 now=GM_OUT:20261201..

| Era | Groups (hold-out) | Races train / hold-out |
|---|---|---|
| Now (GM, Dec 1-14) | 14 (3) | 367 / 97 |
| Then (GL, Jul 22-Nov 30) | 39 (8) | 406 / 122 |

`tools/build_roles.py` builds every role (era, outfit, style) from training records only and writes a roster plus a
build-support manifest (fields as in D1 S-16). Builds are deduplicated by fingerprint; each role is one complete
observed anchor (D1 S-15 ranking) from the first non-empty tier: outfit, character, style pool (base aptitude >= B).
A Runaway role uses logged Runaway builds when there are any, else the Front build plus 202051, labelled synthetic.
Nominal skill costs come from `data/names.json` `skill_sp` (engine data), which is already cumulative (a gold or
upgraded skill includes its lower levels); uniques cost 0. Pooled era resource ceilings (nearest rank, distinct training builds):

| Era | Stat sum q25 / q50 / q90 | Skill cost q25 / q50 / q90 |
|---|---|---|
| Then | 4912 / 5070 / 5312 | 3510 / 3680 / 4070 |
| Now | 5270 / 5447 / 5740 | 3790 / 3980 / 4380 |

`tools/make_roles.sh GL_OUT GM_OUT` regenerates all 14 variants in `configs/draft5v5/roles/`: representative (50%
kit, primary), share40, share60, observed_kit (unmodified anchors), equal_budget (q50), low_resource (q25) and
specialist (q90). Roles that no candidate fits under a ceiling are listed as `unsupported` in the support file and
left out of that roster (never silently). Skills with no known cost (1000013, 202542, 108501211) are flagged.
The older `tools/build_roster.py` rosters (`global_roster.json`, `then_roster.json`) stay as they were for the
existing configs and pilot.

## D1 study stages (`draft5v5 study`)

A draft config with a `study` block runs the D1 constructs (DESIGN §6.9). Module docs: `src/draft/study.rs`.

    draft5v5 study-plan CFG                      # races per stage and the seed audit
    draft5v5 study CFG --stage value  --out DIR (--smoke | --pilot | --prereg-tag TAG)
    draft5v5 study CFG --stage select --out DIR ...   # CAL_SELECT: comparator groups, counter c* -> selection.json
    draft5v5 study CFG --stage confirm --out DIR ...  # CAL_CONFIRM: P1, P2, P4 of every group (publish before MAIN)
    draft5v5 study CFG --stage main   --out DIR ...   # MAIN: P1, P2, P4 on shared blocks, P3 drafts
    python3 -I tools/analyze_study.py --now NOW_DIR --then THEN_DIR [--method eb|hoeffding|normal]

`study` block: `arm` (must allow Runaways), `format` (P3 drafts), `policy` (greedy, P3), `k` (default: Runaway
outfits), `shortlist_factor` (3), `course_weights` (course_set_id -> weight; empty = equal), `cal_select`,
`cal_confirm`, `main` (`p1_blocks` per map, `p2_matches`, `p4_matches`), `p2_reruns` (4), `p3_drafts`.

Seed domains (`seeds` / `study-plan` audit them): `value_table` (replicate 0 = VALUE_1, replicate 1 = VALUE_2),
`draft_races`, then `CAL_SELECT.p1/.p2/.p4`, `CAL_CONFIRM.*`, `MAIN.*`, laid out in that order from `seed_offset`.
P3 drafts take their RNG and tie salt from `MAIN.p3` (one index per draft; no engine seeds).

Registered procedures (my implementation of D1; review welcome):
- **Opportunity:** one focal slot in team A (random position); the other 9 runners (P4: 11, with the opponent's
  bench) are distinct outfits drawn uniformly from outfits outside every focal group (Runaway outfits and all
  comparator members), each in a uniform non-Runaway style. No other Runaway is ever on the field (isolated design).
- **Focal role of a group:** its member with the highest VALUE_1 team value (k = 0) on the course (P1) or summed
  over the match maps (P2, P4). **Replacement:** the highest-valued non-Runaway role other than the focal role whose
  outfit is not on the field. Ties: seeded tie key.
- **Comparator groups:** front, pace, late, end and overall. Shortlist = top `shortlist_factor x k` distinct outfits
  by weighted VALUE_1 team value; members = the top k by CAL_SELECT P1. VALUE_2 shortlist overlap is reported.
- **P2:** per-horse RNG; baseline (salt 0) and `p2_reruns` reruns with only the focal runner re-salted; every
  trajectory stops at 25 on its own.
- **P3:** greedy vs greedy drafts; at each of the 4 pre-bans the choice is re-evaluated with each group's roles
  disabled (same state, same tie keys); the draft follows the original choice.
- **P4:** map picks alternate (4 each, within each side's dirt/distance limits), then the tiebreaker. Fixed
  vetoes (Runaway-agnostic: computed with the replacement): focal vetoes the opponent map best for the opponent;
  the opponent's reference veto is the focal map best for the focal side. Counters (one adjustment, author Q1):
  `alt_veto` (re-veto knowing the focal role), `bench_swap`, `role_swap` (the one swap that most raises the
  opponent's value over the schedule, k = 1 if the focal role is a Runaway; none if nothing improves). The same
  action applies to the focal and replacement trajectories. c* = argmin CAL_SELECT residual (ties: lower focal
  points, fewer modified blocks, menu order). All 7 scheduled races run; the residual is per scheduled race.

Not modelled in P2/P4 contexts: the goddess (no Barb conditions or Arabian limits), Turk tiebreaker bans.

### Study configs and run budget (drafts for prereg-v1)

`configs/draft5v5/study_now.json` and `study_then.json` use the representative role rosters
(`roles/*_representative.json`), the 103 runnable courses, the open, ban and `isolated` arms (`isolated` = no ban, at
most 1 Runaway per race, for the k = 0 / k = 1 value table), 2 pre-bans, greedy drafter, and course weights = the
common Drafter pick distribution (below). Seeds: Now from 0, Then from 200,000,000 (audited together).

### Course weights (Drafter pick frequency)

`tools/map_weights.py <stats.json> <config.json> <out.json> [--basis picks|races]` turns a Drafter stats snapshot
(`drafter-api.uma.guide/api/stats/umas?season=<id>`, ranked only) into `course_weights`. Snapshots (2026-12-15,
trimmed to `summary` and `trackEntries`) and outputs are in `configs/draft5v5/map_weights/`:

| Meta | Drafter season | Ranked matches | Picks | Courses at 0 | 11504 share (`--missing-weight-now` / `-then`) |
|---|---|---|---|---|---|
| Now | Season 3 (Grandmasters) | 247 | 1,482 | 22 | 0.0040 |
| Then | Season 2 (Grand Concert) | 2,152 | 12,912 | 7 | 0.0012 |

The primary course weights are **common to both metas** (D1 S-01, adopted in DESIGN §6.9: one frozen Drafter pick
distribution for Then and Now; era-specific weights are secondary). `common_picks.json` averages the two seasons'
pick shares with equal weight (`tools/map_weights.py S2,S3 ...`) and is copied into `study.course_weights` of both
study configs; its 11504 share is 0.002605 (pass it as `--missing-weight` to `tools/analyze_study.py`). Only 6 courses
have weight 0 (no picks in either season), and every course picked in either season has weight > 0, so the
era-specific weights (`now_picks.json` = S3, `then_picks.json` = S2, Sean confirmed Then = S2) can be applied in the
analysis by reweighting. `*_races.json` (rankedRaces, races actually run including tiebreakers) is a sensitivity.
Courses with weight 0 are never drawn for P2/P4 and add nothing to the shortlist, so the equal-weight sensitivity
is recomputed for P1 only (it runs every course).

| Stage | Sizes | Races at most (Now / Then) |
|---|---|---|
| value | 2 replicates x 103 maps, 2,048 per (role, map, k) stratum (DESIGN §3), cap 400,000/map; plus the open-arm table for P3 | 123.6M cap; ~53M / ~45M expected |
| select | P1 1,024 blocks/course for every shortlisted role; P4 4,096 matches x 4 counters | 14.9M / 11.5M |
| confirm | P1 2,048 blocks/course; P2 4,096; P4 4,096 | 4.9M |
| main | P1 8,192 blocks/course; P2 32,768 baselines x 4 reruns (also the 32,768-match P1 companion); P4 16,384; P3 32,768 drafts | 26.6M |

The value table stops once every feasible stratum has 2,048 appearances. A dry run of the allocation alone (no races,
9 maps) needs about 102,000 races per map per replicate for the isolated arm (Now and Then) and 310,000 (Now) /
231,000 (Then) for the open arm, so the 400,000 cap is not reached. Expected study total: about 99M races (Now) and
88M (Then), about 15-17 h per meta at the measured 0.6 ms per race (8 threads, Sean's PC). P1 runs each distinct role
once per block, so its real count is lower than `study-plan`'s upper bound.

The unrestricted multi-Runaway draft companion is `draft_now_v1.json` / `draft_then_v1.json`: the same representative
rosters, maps, conditions and policies, arms open and ban (no per-race Runaway cap beyond the roster), 32,768 matches
per matchup x arm x format (2 and 3 pre-bans), value tables at 2,048 per stratum with a replicate (cap 400,000/map).
Seeds: Now from 100,000,000, Then from 300,000,000. Expected about 74M races (Now) and 58M (Then), cap 167.6M. `draft5v5 seeds` over the four configs
and the pilot finds no overlap.

The composition stress tests (DESIGN §3, 126 x 126 screen, 16 x 16 confirmation, 32 contrasts) are mechanical only
and are frozen in a follow-up tag before they run.

### Standardized-stats secondary arm (`study_*_std.json`, after prereg-v1)

Sean's concern (2026-12-16): stats in the logs are a snapshot of each player's training, so a comparator may beat
the Runaway because its logged stamina or a built-in recovery skill lets it reach full spurt, not because of the
style. The secondary arm keeps every role's skills from the logs and replaces the five stats and the map aptitudes:

* speed, power, guts and wisdom = the per-style median of the representative roster (Runaway uses the Front line);
* distance and surface aptitude on each map (`raise_aptitude_from: 3`): a role's aptitude for that map's distance
  category and surface becomes A when it is E or better (players spark E-B up; S counts as A, so no role gets an S
  bonus). F and G stay as logged. Raises share a spark budget of 4 grades per map (`aptitude_budget: 4`,
  `aptitude_order: closer_first`): the aptitude closer to A is raised fully first (distance on a tie), the other gets
  what is left, so E medium + E dirt becomes A + E. In the logs, 95% (Now) / 97% (Then) of builds raise 4 grades or
  fewer in total, against the base aptitudes in `data/names.json` `card` (94% Now, 95% Then). Style aptitude stays as logged. Sean, 2026-12-16: in real races 94% (Now) / 93%
  (Then) of runners are A or S on the race's distance and 97% / 97% on its surface;
* stamina = solved per course x style (`draft5v5 std-stamina CONFIG --data-dir data --out DIR`): skill-less probes
  (Runaways keep only 202051, every probe A on the map's distance and surface and in every style) in a fixed
  10-runner field (1 Runaway, 2 Front, 3 Pace, 2 Late, 2 End), the tested style
  at the candidate stamina and the rest at `others_stamina`; the smallest stamina from `min` to `max` in `step`s
  where at least `target_share` (0.9) of the tested style's runners reach full spurt without running out of HP, at
  `reps` races per candidate. Unsolved cells get `max` and are listed in `std_stamina.csv`.
  `tools/fill_std_stamina.py CONFIG CSV --cap N` writes the table into the config. Sean (2026-12-16) capped stamina at
  the highest stamina in that era's logs (Then 1193, Now 1219), so no role gets a stamina no logged build has; the
  script lists the cells at the cap (mostly 2600 m+), where skill-less runners fall short of the 90% target and
  recovery skills still matter.

The block is `stat_override` in the config (`label`, `stats`, `stamina`, `solver`). A config without it behaves
exactly as before, so prereg-v1 outputs are unchanged. The arm runs the same study stages with its own seeds
(Now from 400,000,000, Then from 500,000,000; the solver uses the `std_stamina` domain at the end of each layout).
Recovery-off check (Sean, 2026-12-16): `study.recovery_off_courses` (the 11 courses of 2600 m or more, 6% of
the common pick weight) makes the MAIN stage rerun P1 on those courses with every HP-recovery ability cut to 1/10,000 of max HP
(`draftsim::without_recovery`; skills still trigger, keep their other effects and still count as heals, so RNG draws
and heal-count conditions such as 110061 `activate_count_heal>=3` are unchanged), on the same
MAIN.p1 keys, into `p1_main_norec.csv`. The comparator roles and replacements are the arm's own, so each row is
paired with the same block in `p1_main.csv`; the difference is the share of each lead that comes from healing. Long
courses are also reported apart because the stamina cap binds there.
`tools/compare_std.py LOGGED_REPORT STD_REPORT LOGGED_DIR STD_DIR` prints, per construct and comparator group, the
logged and standardized excess, the lead change (standardized minus logged excess; positive = the comparator's lead shrank), and the recovery skills
(`ability_type` 9, positive, self-target) each comparator role holds, and the recovery-off table (Runaway's P1
excess on the long courses with recovery on and off, paired, course-weighted). Then is exploratory because its logged-stats
results were seen before this arm was registered.

### Equal-build arm (`study_*_eq.json`, Sean 2026-12-17; replaces the std arm)

Sean found the std arm unrealistic (logged kits of very different size and quality still decided the leads) and
asked for one equal build per role, so that only each Uma's own skills differ. Rule approved 2026-12-17 15:05 UTC,
built by `tools/build_equal_kits.py` (rule in its docstring) from the training-partition logs and a GameTora
snapshot of each outfit's own skill lists (`tools/gametora_snapshot.py` -> `configs/draft5v5/equal/gametora_cards.json`;
source and raw-file SHA-256 inside):

* stats: one line for every style. Then 1600 / 1200 / 700 / 1200 (speed / power / guts / wisdom), Now 1500 / 1300 /
  1000 / 1300 (GM speed cap; about the top 10% of GM builds). Stamina solved per course x style as in the std arm,
  capped at the era's logged maximum (Then 1193, Now 1219);
* aptitudes: the outfit's game base grades (`data/names.json` card row). Distance and surface then follow the spark
  rule (`raise_aptitude_from: 3`, budget 4, closer first). Style = base + 2 grades, never past A
  (`equal.style_raise`);
* skills: one kit per (map, outfit, style) inside an SP budget = Q90 of the era's nominal skill cost (Then 4,070,
  Now 4,380): unique (level 5, the modal logged level), Runaway skill for Runaway roles, the outfit's own gold skills
  that can fire on the map (evolved forms in Now only; the Then logs hold none), the era's two most-run inherited
  uniques for the style and distance category, own white skills that half the outfit's logged builds run, then the
  shared style kit by popularity;
* own-skills-off check: `study.own_skills_off` reruns P1 MAIN on every map with `equal.kit_own_off` (no unique, own
  golds or own whites; the shared kit refilled to the same budget), on the same keys, into `p1_main_ownoff.csv`.

The block is `stat_override.equal` (`aptitudes`, `kits`, `kit`, `kit_own_off`). Configs without it are unchanged.
Seeds: Now from 800,000,000, Then from 900,000,000. Sean (2026-12-17): equal-build Now is co-primary with the
prereg-v1 main run; equal-build Then is exploratory (its main run was seen first).

## Decided in DESIGN.md §3 (A6b) and still open

Sample sizes are fixed in DESIGN.md §3 (A6b stats review): composition screen 126x126 at 32 races, confirmation 16x16
at 3,072 races plus 32 one-slot R->F contrasts, 32,768 draft matches per matchup x arm x format x meta, P1 32,768
paired matches plus 8,192 races per course, P2 16,384 baselines x 4 reruns, value table 2,048 focal appearances per
stratum plus a replicate table. The frozen configs carry these sizes, one `seed_offset` per stage, and are listed in
the prereg manifest.

Stamina: the solver already scores runner-level success (share of the style's runners with full spurt and HP left).
The 90% target and the 80%/95% sensitivities are three runs with `target_share` 0.9 / 0.8 / 0.95; the 2,048-seed search
and 8,192-seed confirmation are two runs with different `seed_offset`. A cell with no feasible stamina reports `none`
and stays in the grid, flagged. Race-clustered uncertainty is left to the analysis code.

### Team-points drafter and build resampling (DESIGN §6.14, Sean 2026-12-18)

- `value_basis` (top-level config key): `individual` (default, the prereg-v1 drafter: an Uma's own 4/2/1 points) or
  `team` (its team's points per race with the Uma on the team, `ValueTable::team_value`; 3.5 when a cell has no
  samples). It changes every greedy drafter choice: bans, picks, vetoes, lineups and the map edge. The default is left
  out when a config is serialized, so frozen configs are unchanged.
- `draft5v5 study CFG --stage p3team --out DIR`: the MAIN P3 drafts again with `value_basis: team`, on the same MAIN.p3
  keys and the folder's value tables (`value_rep0.json`, `value_p3.json`) and `selection.json`, into
  `p3_main_team.csv` (paired with `p3_main.csv`). No races are run.
- `draft_now_v2_team.json` / `draft_then_v2_team.json`: the v1 draft companions with `value_basis: team`, seeds from
  600M / 690M.
- Running prereg-v5 configs: the `--prereg-tag` guard looks for every manifest config beside the one being run, and
  prereg-v5 spans `configs/draft5v5/` and `configs/draft5v5/bootstrap/`. Stage them first with
  `python3 -I tools/stage_prereg.py prereg/prereg-v5.json STAGED` (copies all 48 into one folder and checks each hash)
  and run from there, e.g. `draft5v5 study STAGED/study_now.json --stage p3team --prereg-tag prereg-v5 ...`.
- Build resampling: `tools/build_roles.py --bootstrap-seed r` resamples the meta's training session groups with
  replacement; a group drawn k times counts as k distinct clusters (copy-tagged fingerprints, so multiplicities are kept). `tools/make_bootstrap_configs.py`
  writes `configs/draft5v5/bootstrap/study_<meta>_bsNN.json` (r = 1..20; seeds Now from 1,000M and Then from 1,035M,
  1.5M apart): the base roster's roles with the resampled builds (a role the resample can't build keeps its base build;
  `bootstrap_kept_base_<meta>.json`), MAIN P1 only at 2,048 blocks. Each run folder gets the base run's
  `value_rep0.json` and `selection.json`, so the compared roles stay fixed and only the builds change; then
  `--stage main`. `tools/analyze_bootstrap.py --main MAIN_DIR --runs DIR...` summarises the P1 excess over resamples.
