# Response to the Codex A5 review of PR 2 (reviewed head af068c7)

Fixed on branch `draft5v5-harness`. Tests: 106 pass (69 upstream + 37 harness). Shared-RNG engine still matches
447 of 466 GM log replays exactly, as before the changes (the misses are the Dec 14 game change and course 11504).

| ID | Status | What changed |
|---|---|---|
| A5-01 | Fixed | `src/draft/cli.rs`: option values can't be empty or start with `-`; `--smoke` and `--prereg-tag` exclude each other; a tag must be `prereg-v<N>` and `prereg/<tag>.json` must exist, name a 40-hex design commit and list the config's FNV hash. Parser tests. |
| A5-02 | Fixed (analysis mode) | Measured displacement is documented. `rng_mode: per_horse` gives each horse its own stream (every draw is attributed to a horse, tested); `rng_interventions` re-salts only Runaway streams (P2). The game's shared RNG stays the default and is bit-exact. Independent-seed rerun = another `base_seed`. |
| A5-03 | Fixed | `counterfactuals` block with `base`, `skill_only` (exact input minus 202051, asserted) and `front_build`. The best legal alternative comes from the draft sim. |
| A5-04 | Labelled | No ownership model; `roster_model` ("unrestricted roster") is written to provenance. Roster limited to Global charas; Runaway only for the 4 Global Runaway Umas. Open for Sean: does Drafter restrict ownership? |
| A5-05 | Fixed | Map preferences use one reference table (first open arm) in every arm (`map_reference: common`); `own_arm` for an adaptive comparison. Test: map phases identical across arms. |
| A5-06 | Fixed | Other-Runaway counts 0..9 kept apart; fallback order exact, pooled 3+, map mean, default; `value_sources.csv` counts each. |
| A5-07 | Fixed | Seeded tie key for Uma, map, style and lineup ties; tie counts per match in `draft_matches.csv`. |
| A5-08 | Fixed | Greedy lineups predict the opponent's Runaways from its own declared policy and bench choice; drafting counts are capped per side. |
| A5-09 | Partly | Solver inputs validated (`reps > 0`, `0 < target_share <= 1`). Estimand and clustered uncertainty are a DESIGN decision (listed below). |
| A5-10 | Open (design) | How infeasible Runaway builds are handled must be pre-registered. The Global roster now uses GM builds, not solved stamina. |
| A5-11 | Fixed | `map_rules.arabian`: `distance_only` (default, per Sean), `distance_and_dirt`, `dirt_instead_of_distance`; tests with explicit limits. |
| A5-12 | Fixed | Build-time commit and dirty flag (`build.rs`), commit at run time, executable hash, hash over every data file. Design commit comes from the prereg manifest. |
| A5-13 | Fixed | `races.events: true` writes `race_events.csv` (pace-up and other mode spans, skill effects). Draw indices not exported. |
| A5-14 | Fixed | Draft config needs at least picks + 1 distinct maps; global pool excludes 11504 (no engine data). |
| A5-15 | Fixed | Docs corrected (slot R-1); test for R = 1..5. |
| A5-16 | Fixed | Popularity is an independent seeded permutation. |
| A5-17 | Fixed | Names with commas, quotes or line breaks are rejected at validation. |
| A5-18 | Fixed | `--out` must be new or empty. |

Also from Sean (2026-12-15): first side is a seeded coin flip per (matchup, match), paired across arms; final picks
T2-T1-T1-T2, map picks/vetoes and race order confirmed; goddess drawn once per match with equal odds; per-map
season/weather/ground drawn from the GM-log frequencies.
