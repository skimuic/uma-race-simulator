//! Harness tests that run the engine (smoke-sized).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::OnceLock;

use crate::data::{DataEra, GameData};
use crate::draft::config::{Comp, CompSel, Config, RaceBlock, SpotStruggleEntry, Style};
use crate::draft::experiment::{self, Provenance};
use crate::draft::rules::{Team, play_match};
use crate::draft::run;

fn smoke_config() -> Config {
    let s = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/configs/draft5v5/smoke.json"
    ))
    .unwrap();
    Config::from_json(&s).unwrap()
}

fn load(entry: SpotStruggleEntry) -> GameData {
    let mut d = GameData::load(Path::new(crate::data::DATA_DIR), DataEra::current()).unwrap();
    run::apply_spot_struggle(&mut d, entry);
    d
}

fn data() -> &'static GameData {
    static D: OnceLock<GameData> = OnceLock::new();
    D.get_or_init(|| load(SpotStruggleEntry::GameData))
}

fn tmp(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("draft5v5-test-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    p
}

/// Rows of a harness CSV (metadata lines skipped), as column name -> value maps.
fn read_csv(p: &Path) -> Vec<HashMap<String, String>> {
    let s = std::fs::read_to_string(p).unwrap();
    let mut lines = s.lines().filter(|l| !l.starts_with('#'));
    let head: Vec<String> = lines
        .next()
        .unwrap()
        .split(',')
        .map(str::to_string)
        .collect();
    lines
        .map(|l| {
            head.iter()
                .cloned()
                .zip(l.split(',').map(str::to_string))
                .collect()
        })
        .collect()
}

#[test]
fn game_data_entry_gap_is_3_75_and_exit_5() {
    let d = data();
    assert_eq!(d.param.CompeteTop.DistanceGap1, 3.75);
    assert_eq!(d.param.CompeteTop.DistanceGap2, 5.0);
    assert_eq!(d.param.CompeteTop.OonigeCount, 1);
    assert_eq!(d.param.CompeteTop.NigeCount, 1);
    // The config default is the game data value.
    assert_eq!(SpotStruggleEntry::default(), SpotStruggleEntry::GameData);
    assert_eq!(
        load(SpotStruggleEntry::M5).param.CompeteTop.DistanceGap1,
        5.0
    );
}

#[test]
fn engine_runs_runaways_as_oonige_and_fronts_not() {
    let cfg = smoke_config();
    let a = Comp([2, 1, 1, 1, 0]);
    let b = Comp([1, 1, 1, 1, 1]);
    for ci in 0..cfg.courses.len() {
        let key = run::race_key(cfg.base_seed, run::TAG_RACE, ci as u64, 0, 0);
        let setup = run::build_race(&cfg, &cfg.courses[ci], a, b, key);
        let res = run::run_race(data(), &cfg.rules, &setup);
        assert_eq!(res.len(), 10);
        for r in &res {
            assert_eq!(r.engine_oonige, r.style == Style::Runaway, "{r:?}");
        }
    }
}

#[test]
fn places_are_a_permutation_and_seven_points_per_race() {
    let cfg = smoke_config();
    for rep in 0..5 {
        for ci in 0..cfg.courses.len() {
            let key = run::race_key(cfg.base_seed, run::TAG_RACE, ci as u64, rep, 0);
            let setup = run::build_race(
                &cfg,
                &cfg.courses[ci],
                Comp([3, 0, 1, 0, 1]),
                Comp([0, 1, 2, 1, 1]),
                key,
            );
            let res = run::run_race(data(), &cfg.rules, &setup);
            let mut places: Vec<i32> = res.iter().map(|r| r.place).collect();
            places.sort();
            assert_eq!(places, (1..=10).collect::<Vec<_>>());
            let p = run::team_points(&res);
            assert_eq!(p[0] + p[1], 7);
            let mut gates: Vec<usize> = res.iter().map(|r| r.gate).collect();
            gates.sort();
            assert_eq!(gates, (1..=10).collect::<Vec<_>>());
            // Slots 0-4 team A, 5-9 team B.
            assert!(
                res[..5].iter().all(|r| r.team == Team::A)
                    && res[5..].iter().all(|r| r.team == Team::B)
            );
            assert!(res.iter().all(|r| r.hp_at_goal <= r.max_hp));
        }
    }
}

#[test]
fn same_key_same_race_and_pairing_keeps_gates() {
    let cfg = smoke_config();
    let c = &cfg.courses[2];
    let key = run::race_key(cfg.base_seed, run::TAG_RACE, 2, 7, 0);
    let (a, b) = (Comp([1, 1, 1, 1, 1]), Comp([0, 2, 1, 1, 1]));
    let s1 = run::build_race(&cfg, c, a, b, key);
    let s2 = run::build_race(&cfg, c, a, b, key);
    assert_eq!(
        run::run_race(data(), &cfg.rules, &s1),
        run::run_race(data(), &cfg.rules, &s2)
    );
    // The Front counterfactual of comp A: same seed, same gates, only slot 0's style differs.
    let s3 = run::build_race(&cfg, c, a.with_runaway_as_front().unwrap(), b, key);
    assert_eq!(s1.input.random_seed, s3.input.random_seed);
    assert_eq!(s1.gate_of_slot, s3.gate_of_slot);
    assert_eq!(s1.style_of_slot[0], Style::Runaway);
    assert_eq!(s3.style_of_slot[0], Style::Front);
    assert_eq!(s1.style_of_slot[1..], s3.style_of_slot[1..]);
    // Keys differ across reps and courses; gate draws are permutations.
    let k2 = run::race_key(cfg.base_seed, run::TAG_RACE, 2, 8, 0);
    assert_ne!(key, k2);
    assert_ne!(key, run::race_key(cfg.base_seed, run::TAG_MATCH, 2, 7, 0));
    let mut g = run::gate_of_slot(k2, 10);
    g.sort();
    assert_eq!(g, (0..10).collect::<Vec<_>>());
    assert!(run::engine_seed(key) >= 0);
}

#[test]
fn gate_draw_is_roughly_uniform() {
    // Slot 0 lands in each of 10 gates about 10% of the time.
    let mut counts = [0u32; 10];
    for k in 0..20_000u64 {
        counts[run::gate_of_slot(run::race_key(1, run::TAG_RACE, k, 0, 0), 10)[0]] += 1;
    }
    for c in counts {
        assert!((1700..2300).contains(&c), "{counts:?}");
    }
}

#[test]
fn at_most_one_runaway_struggle_and_one_front_struggle_per_race() {
    // Five Runaways per team: no runner joins more than one spot struggle (OonigeCount = NigeCount = 1), and with
    // eight Runaways on track some of them do struggle.
    let cfg = smoke_config();
    let mut any = 0;
    for rep in 0..10 {
        for ci in 0..cfg.courses.len() {
            let key = run::race_key(cfg.base_seed, run::TAG_RACE, ci as u64, rep, 0);
            let setup = run::build_race(
                &cfg,
                &cfg.courses[ci],
                Comp([5, 0, 0, 0, 0]),
                Comp([3, 2, 0, 0, 0]),
                key,
            );
            let res = run::run_race(data(), &cfg.rules, &setup);
            for r in &res {
                assert!(r.spot_struggle_count <= 1, "{r:?}");
                if r.spot_struggle_count == 0 {
                    assert_eq!(r.spot_struggle_time, 0.0);
                }
            }
            any += res
                .iter()
                .filter(|r| r.style == Style::Runaway && r.spot_struggle_count > 0)
                .count();
        }
    }
    assert!(any > 0, "eight Runaways never struggled");
}

#[test]
fn spot_struggle_switch_changes_entries() {
    // With 5 m entry, at least as many Runaways enter a struggle in total as with 3.75 m, over the same seeds, and the
    // switch makes a difference somewhere.
    let cfg = smoke_config();
    let d5 = load(SpotStruggleEntry::M5);
    let (mut n375, mut n5, mut differ) = (0, 0, false);
    for rep in 0..20 {
        for ci in 0..cfg.courses.len() {
            let key = run::race_key(cfg.base_seed, run::TAG_RACE, ci as u64, rep, 0);
            let setup = run::build_race(
                &cfg,
                &cfg.courses[ci],
                Comp([2, 0, 1, 1, 1]),
                Comp([2, 0, 1, 1, 1]),
                key,
            );
            let a = run::run_race(data(), &cfg.rules, &setup);
            let b = run::run_race(&d5, &cfg.rules, &setup);
            let c = |res: &[run::RunnerResult]| {
                res.iter()
                    .filter(|r| r.style == Style::Runaway && r.spot_struggle_count > 0)
                    .count()
            };
            n375 += c(&a);
            n5 += c(&b);
            differ |= a != b;
        }
    }
    assert!(differ, "switch had no effect in 100 races");
    assert!(n5 >= n375, "5 m: {n5}, 3.75 m: {n375}");
}

fn tiny_config() -> Config {
    let mut cfg = smoke_config();
    cfg.races = Some(RaceBlock {
        reps: 4,
        events: false,
    });
    cfg.compositions = CompSel::List(vec![
        "R1F0P2L1E1".into(),
        "R0F1P2L1E1".into(),
        "R2F0P1L1E1".into(),
    ]);
    cfg.opponents = CompSel::List(vec!["R0F1P2L1E1".into(), "R1F0P2L1E1".into()]);
    if let Some(m) = &mut cfg.matches {
        m.count = 6;
    }
    cfg
}

#[test]
fn output_is_identical_for_any_thread_count() {
    let cfg = tiny_config();
    let (d1, d4) = (tmp("t1"), tmp("t4"));
    let prov = Provenance::default();
    let n1 = experiment::run(&cfg, data(), &prov, &d1, 1).unwrap();
    let n4 = experiment::run(&cfg, data(), &prov, &d4, 4).unwrap();
    assert_eq!(n1, n4);
    for f in [
        "race_runners.csv",
        "race_summary.csv",
        "match_runners.csv",
        "matches.csv",
        "match_summary.csv",
    ] {
        assert_eq!(
            std::fs::read(d1.join(f)).unwrap(),
            std::fs::read(d4.join(f)).unwrap(),
            "{f}"
        );
    }
}

#[test]
fn ban_arm_has_no_runaways_and_open_arm_allows_five() {
    let mut cfg = smoke_config();
    cfg.compositions = CompSel::Keyword("all".into());
    cfg.opponents = CompSel::Keyword("all".into());
    let open = cfg.arms.iter().position(|a| !a.runaway_ban).unwrap();
    let ban = cfg.arms.iter().position(|a| a.runaway_ban).unwrap();
    // Without a per-race cap: up to 5 Runaways a team.
    cfg.arms[open].max_runaways_per_race = None;
    let cells = experiment::cells(&cfg, false).unwrap();
    assert_eq!(cells.iter().filter(|c| c.arm == open).count(), 126 * 126);
    assert_eq!(cells.iter().filter(|c| c.arm == ban).count(), 56 * 56);
    assert!(
        cells
            .iter()
            .filter(|c| c.arm == ban)
            .all(|c| c.a.runaways() == 0 && c.b.runaways() == 0)
    );
    assert!(
        cells
            .iter()
            .any(|c| c.arm == open && c.a.runaways() == 5 && c.b.runaways() == 5)
    );
    // With the Drafter cap of 4 per race (one costume per Runaway Uma), only pairs with 4 or fewer remain.
    cfg.arms[open].max_runaways_per_race = Some(4);
    let capped = experiment::cells(&cfg, false).unwrap();
    let all = Comp::enumerate(5, 5);
    let want = all
        .iter()
        .flat_map(|a| all.iter().map(move |b| (a, b)))
        .filter(|(a, b)| a.runaways() + b.runaways() <= 4)
        .count();
    assert_eq!(capped.iter().filter(|c| c.arm == open).count(), want);
    assert!(
        capped
            .iter()
            .filter(|c| c.arm == open)
            .all(|c| c.a.runaways() + c.b.runaways() <= 4)
    );
    assert_eq!(capped.iter().filter(|c| c.arm == ban).count(), 56 * 56);
}

/// Recomputes the summaries and match outcomes from the raw runner rows, the way an independent reviewer would.
#[test]
fn summaries_recompute_from_raw_rows() {
    let cfg = tiny_config();
    let dir = tmp("recompute");
    experiment::run(&cfg, data(), &Provenance::default(), &dir, 3).unwrap();

    // Races: team points per race from runner points; points must follow 4/2/1 by place.
    let runners = read_csv(&dir.join("race_runners.csv"));
    let mut races: BTreeMap<(String, String, String, String, String), [i32; 2]> = BTreeMap::new();
    let mut first: BTreeMap<(String, String, String, String, String), String> = BTreeMap::new();
    for r in &runners {
        let place: i32 = r["place"].parse().unwrap();
        let pts: i32 = r["points"].parse().unwrap();
        assert_eq!(
            pts,
            [4, 2, 1].get((place - 1) as usize).copied().unwrap_or(0)
        );
        assert_eq!(r["engine_oonige"] == "1", r["style"] == "runaway");
        let k = (
            r["arm"].clone(),
            r["course"].clone(),
            r["comp_a"].clone(),
            r["comp_b"].clone(),
            r["rep"].clone(),
        );
        races.entry(k.clone()).or_default()[(r["team"] == "B") as usize] += pts;
        if place == 1 {
            first.insert(k, r["team"].clone());
        }
    }
    let summary = read_csv(&dir.join("race_summary.csv"));
    assert_eq!(summary.len(), experiment::cells(&cfg, true).unwrap().len());
    for s in &summary {
        let ks: Vec<_> = races
            .iter()
            .filter(|(k, _)| {
                k.0 == s["arm"] && k.1 == s["course"] && k.2 == s["comp_a"] && k.3 == s["comp_b"]
            })
            .collect();
        assert_eq!(ks.len().to_string(), s["n"]);
        let mean_a = ks.iter().map(|(_, p)| p[0] as f64).sum::<f64>() / ks.len() as f64;
        assert!((mean_a - s["mean_points_a"].parse::<f64>().unwrap()).abs() < 1e-5);
        let fa = ks.iter().filter(|(k, _)| first[*k] == "A").count() as f64 / ks.len() as f64;
        assert!((fa - s["p_first_a"].parse::<f64>().unwrap()).abs() < 1e-5);
        assert!(ks.iter().all(|(_, p)| p[0] + p[1] == 7));
    }

    // Matches: replay the first-to-25 rule over each match's races in order.
    let mr = read_csv(&dir.join("match_runners.csv"));
    let mut per_match: BTreeMap<(String, String, String, u32), BTreeMap<u32, [i32; 2]>> =
        BTreeMap::new();
    for r in &mr {
        let k = (
            r["arm"].clone(),
            r["comp_a"].clone(),
            r["comp_b"].clone(),
            r["match"].parse().unwrap(),
        );
        per_match
            .entry(k)
            .or_default()
            .entry(r["race_no"].parse().unwrap())
            .or_default()[(r["team"] == "B") as usize] += r["points"].parse::<i32>().unwrap();
    }
    let matches = read_csv(&dir.join("matches.csv"));
    assert_eq!(matches.len(), per_match.len());
    for m in &matches {
        let k = (
            m["arm"].clone(),
            m["comp_a"].clone(),
            m["comp_b"].clone(),
            m["match"].parse().unwrap(),
        );
        let rs = &per_match[&k];
        // Races numbered 1..=n with no gaps, and none after the decision.
        assert_eq!(
            rs.keys().copied().collect::<Vec<_>>(),
            (1..=rs.len() as u32).collect::<Vec<_>>()
        );
        let o = play_match(&cfg.rules, |i| {
            rs.get(&(i as u32 + 1))
                .copied()
                .expect("match ran fewer races than the rule needs")
        });
        assert_eq!(o.races_played, rs.len());
        assert_eq!(o.races_played.to_string(), m["races_played"]);
        assert_eq!(o.points[0].to_string(), m["points_a"]);
        assert_eq!(o.points[1].to_string(), m["points_b"]);
        assert_eq!(o.winner.map_or("draw", |t| t.label()), m["winner"]);
    }
}

#[test]
fn stamina_solver_rows_meet_the_target_share() {
    let mut cfg = smoke_config();
    cfg.courses.truncate(2);
    let sv = cfg.stamina_solver.as_mut().unwrap();
    sv.reps = 4;
    sv.step = 200;
    let rows = experiment::solve_stamina(&cfg, data(), 4).unwrap();
    assert_eq!(rows.len(), 2 * 5);
    for r in &rows {
        if let Some(s) = r.stamina {
            assert!(r.share >= 0.9 && (400..=1600).contains(&s), "{r:?}");
        }
    }
}

mod draft {
    use super::*;
    use crate::draft::draftsim::{self, Action, DraftConfig, DraftRules, Rng, Side, Variant};

    fn cfg() -> DraftConfig {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/configs/draft5v5/draft_smoke.json"
        ))
        .unwrap();
        let mut c = DraftConfig::from_json(&s).unwrap();
        c.matches = 6;
        c.value_table.races_per_map = 30;
        c
    }

    #[test]
    fn default_order_is_snake_with_bans_and_vetoes() {
        let d = DraftRules::default();
        let order = |v: &[draftsim::Step]| {
            v.iter()
                .map(|s| if s.side == Side::First { '1' } else { '2' })
                .collect::<String>()
        };
        assert_eq!(order(&d.uma_steps[..10]), "1221122112");
        let f = draftsim::DraftConfig::from_json(
            &std::fs::read_to_string(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/configs/draft5v5/draft_smoke.json"
            ))
            .unwrap(),
        )
        .unwrap()
        .formats;
        // Uma Drafter's default ranked pre-bans (2-1-2-1) and the 3-ban snake (2-1-1-2-2-1).
        assert_eq!(order(&f[0].ban_steps()), "2121");
        assert_eq!(order(&f[1].ban_steps()), "211221");
        let mk = |o| draftsim::Format {
            name: String::new(),
            prebans_per_team: 3,
            preban_order: o,
        };
        assert_eq!(
            order(&mk(draftsim::BanOrder::SnakeT1First).ban_steps()),
            "122112"
        );
        assert_eq!(
            order(&mk(draftsim::BanOrder::AlternateT1First).ban_steps()),
            "121212"
        );
        let count = |side, a| {
            d.uma_steps
                .iter()
                .filter(|s| s.side == side && s.action == a)
                .count()
        };
        for side in [Side::First, Side::Second] {
            assert_eq!(count(side, Action::BanUma), 0);
            assert_eq!(count(side, Action::VetoUma), 1);
            // 5 snake picks + 2 final picks, minus the other side's veto = 6 kept.
            assert_eq!(count(side, Action::PickUma), 7);
            assert_eq!(
                d.map_steps
                    .iter()
                    .filter(|s| s.side == side && s.action == Action::PickMap)
                    .count(),
                4
            );
            assert_eq!(
                d.map_steps
                    .iter()
                    .filter(|s| s.side == side && s.action == Action::VetoMap)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn drafts_are_legal_for_every_policy_and_arm() {
        let c = cfg();
        let classes: Vec<_> = c
            .maps
            .iter()
            .map(|m| draftsim::map_class(data(), m))
            .collect();
        for (ai, arm) in c.arms.iter().enumerate() {
            let table = draftsim::build_value_table(&c, data(), ai, 4);
            for format in &c.formats {
                let ctx = draftsim::Ctx {
                    cfg: &c,
                    arm,
                    format,
                    table: &table,
                    map_table: &table,
                    salt: 99,
                    ablate: &[],
                };
                for p1 in &c.policies {
                    for p2 in &c.policies {
                        for m in 0..4 {
                            let mut rng = Rng::new(run::race_key(7, 1, m, 0, 0));
                            let st = draftsim::run_draft(&ctx, data(), [p1, p2], &mut rng).unwrap();
                            // No outfit twice anywhere.
                            let all: Vec<i32> = st
                                .banned
                                .iter()
                                .chain(st.picks.iter().flatten())
                                .map(|&u| c.roster[u].card_id)
                                .collect();
                            let mut d = all.clone();
                            d.sort();
                            d.dedup();
                            assert_eq!(d.len(), all.len());
                            assert_eq!(st.banned.len(), 2 * format.prebans_per_team);
                            for side in [Side::First, Side::Second] {
                                assert_eq!(st.kept(side).len(), 6);
                                let mine = &st.map_picks[side.index()];
                                assert_eq!(mine.len(), 4);
                                let (md, per) = draftsim::map_limits(&c, &classes, &st);
                                assert!(md <= 4 && per.iter().sum::<usize>() <= 9);
                                assert!(mine.iter().filter(|&&x| classes[x].1).count() <= md);
                                for cat in 0..4 {
                                    assert!(
                                        mine.iter().filter(|&&x| classes[x].0 == cat).count()
                                            <= per[cat]
                                    );
                                }
                                assert_eq!(st.surviving_maps(side).len(), 3);
                            }
                            let maps = st.race_maps(&c.map_rules.race_order);
                            assert_eq!(maps.len(), 7);
                            assert_eq!(*maps.last().unwrap(), st.tiebreaker);
                            let mut dm = maps.clone();
                            dm.sort();
                            dm.dedup();
                            assert_eq!(dm.len(), 7);
                            for side in [Side::First, Side::Second] {
                                let (p, o) = if side == Side::First {
                                    (p1, p2)
                                } else {
                                    (p2, p1)
                                };
                                let l =
                                    draftsim::choose_lineup(&ctx, p, o, &st, side, &maps, &mut rng);
                                assert_eq!(l.len(), 5);
                                let kept = st.kept(side);
                                assert!(l.iter().all(|v| kept.contains(&v.uma)));
                                let mut u: Vec<usize> = l.iter().map(|v| v.uma).collect();
                                u.dedup();
                                assert_eq!(u.len(), 5);
                                if arm.runaway_ban {
                                    assert!(l.iter().all(|v| v.style != Style::Runaway));
                                }
                                assert!(l.iter().all(|v| v.style != Style::Runaway
                                    || c.roster[v.uma].runaway_capable()));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn ban_arm_runs_runaway_only_umas_as_fronts_without_the_skill() {
        let c = cfg();
        let turbo = c
            .roster
            .iter()
            .position(|u| u.name == "Twin Turbo")
            .unwrap();
        assert_eq!(c.roster[turbo].styles(false), vec![Style::Runaway]);
        assert_eq!(c.roster[turbo].styles(true), vec![Style::Front]);
        let (open, ban) = (&c.arms[0], &c.arms[1]);
        assert!(!open.runaway_ban && ban.runaway_ban);
        let others: Vec<Variant> = c
            .roster
            .iter()
            .enumerate()
            .filter(|(i, u)| *i != turbo && !u.runaway_capable())
            .take(9)
            .map(|(i, u)| Variant {
                uma: i,
                style: u.styles(false)[0],
            })
            .collect();
        let a = [
            vec![Variant {
                uma: turbo,
                style: Style::Runaway,
            }],
            others[..4].to_vec(),
        ]
        .concat();
        let res = draftsim::run_lineups(&c, data(), open, &c.maps[0], &a, &others[4..9], 1);
        assert!(res[0].engine_oonige);
        let a = [
            vec![Variant {
                uma: turbo,
                style: Style::Front,
            }],
            others[..4].to_vec(),
        ]
        .concat();
        let res = draftsim::run_lineups(&c, data(), ban, &c.maps[0], &a, &others[4..9], 1);
        assert!(res.iter().all(|r| !r.engine_oonige));
        // Even a Runaway variant passed into a ban-arm race loses the skill.
        assert!(
            !c.roster[0]
                .horse_input(Style::Runaway, 5, false)
                .skills
                .iter()
                .any(|s| s.skill_id == crate::draft::config::RUNAWAY_SKILL_ID)
        );
    }

    #[test]
    fn symmetric_map_edge_is_never_above_the_best_vs_mean_edge() {
        let mut c = cfg();
        let table = draftsim::build_value_table(&c, data(), 0, 4);
        let edges = |c: &DraftConfig| -> Vec<Option<f64>> {
            let ctx = draftsim::Ctx {
                cfg: c,
                arm: &c.arms[0],
                format: &c.formats[0],
                table: &table,
                map_table: &table,
                salt: 0,
                ablate: &[],
            };
            (0..c.maps.len()).map(|m| ctx.runaway_edge(m)).collect()
        };
        assert_eq!(c.map_edge, draftsim::MapEdge::BestVsBest);
        let sym = edges(&c);
        c.map_edge = draftsim::MapEdge::BestVsMean;
        let mean = edges(&c);
        assert!(sym.iter().any(|e| e.is_some()));
        for (a, b) in sym.iter().zip(&mean) {
            if let (Some(a), Some(b)) = (a, b) {
                assert!(a <= b, "{a} > {b}");
            }
        }
    }

    #[test]
    fn team_value_basis_ranks_by_team_points_and_defaults_to_individual() {
        let mut c = cfg();
        assert_eq!(c.value_basis, draftsim::ValueBasis::Individual);
        // The field is left out of serialized configs at its default, so frozen configs keep their bytes.
        assert!(!serde_json::to_string(&c).unwrap().contains("value_basis"));
        let table = draftsim::build_value_table(&c, data(), 0, 4);
        let v = table.variants[0];
        let read = |c: &DraftConfig| {
            let ctx = draftsim::Ctx {
                cfg: c,
                arm: &c.arms[0],
                format: &c.formats[0],
                table: &table,
                map_table: &table,
                salt: 0,
                ablate: &[],
            };
            ctx.val(&table, v, 0, 0)
        };
        assert_eq!(read(&c), table.value(v, 0, 0));
        c.value_basis = draftsim::ValueBasis::Team;
        assert_eq!(
            read(&c),
            table.team_value(v, 0, 0).unwrap_or(draftsim::TEAM_DEFAULT)
        );
        assert!(
            serde_json::to_string(&c)
                .unwrap()
                .contains("\"value_basis\":\"team\"")
        );
        // A full greedy draft runs on team values.
        let ctx = draftsim::Ctx {
            cfg: &c,
            arm: &c.arms[0],
            format: &c.formats[0],
            table: &table,
            map_table: &table,
            salt: 7,
            ablate: &[],
        };
        let p = c.policy("greedy").clone();
        let st = draftsim::run_draft(&ctx, data(), [&p, &p], &mut Rng::new(3)).unwrap();
        assert_eq!(st.banned.len(), 2 * c.formats[0].prebans_per_team);
    }

    #[test]
    fn chunked_draft_resumes_and_merges_to_the_unchunked_output() {
        let c = cfg();
        let mut prov = Provenance::default();
        prov.push("label", "draft-chunk-test");
        let (whole, parts) = (tmp("draft_whole"), tmp("draft_parts"));
        let n_whole = draftsim::run_all(&c, data(), &prov, &whole, 3).unwrap();
        // First session stops after 2 of 7 chunks (simulated by a panic-free early return: run, then delete the rest).
        let mut seen = Vec::new();
        let n_first = draftsim::run_draft_chunked(
            &c,
            data(),
            &prov,
            &parts,
            2,
            Some(7),
            None,
            |k, _, _, _| seen.push(k),
        )
        .unwrap();
        assert_eq!(seen, (0..7).collect::<Vec<_>>());
        for k in 2..7 {
            std::fs::remove_dir_all(parts.join("chunks").join(format!("{k:04}"))).unwrap();
        }
        std::fs::create_dir_all(parts.join("chunks/0002.tmp")).unwrap();
        for f in ["draft_matches.csv", "draft_summary.csv"] {
            std::fs::remove_file(parts.join(f)).unwrap();
        }
        let mut seen = Vec::new();
        let n_rest = draftsim::run_draft_chunked(
            &c,
            data(),
            &prov,
            &parts,
            2,
            Some(7),
            None,
            |k, _, _, _| seen.push(k),
        )
        .unwrap();
        assert_eq!(
            seen,
            vec![2, 3, 4, 5, 6],
            "finished chunks and the value tables are reused"
        );
        assert!(n_rest < n_first && n_first == n_whole);
        for f in [
            "value_table.csv",
            "draft_actions.csv",
            "draft_runners.csv",
            "draft_matches.csv",
            "draft_summary.csv",
            "value_sources.csv",
        ] {
            assert_eq!(
                std::fs::read(whole.join(f)).unwrap(),
                std::fs::read(parts.join(f)).unwrap(),
                "{f}"
            );
        }
        assert!(!whole.join(".work").exists() && !whole.join("tables").exists());
        // Another chunk count is refused.
        assert!(
            draftsim::run_draft_chunked(
                &c,
                data(),
                &prov,
                &parts,
                2,
                Some(6),
                None,
                |_, _, _, _| {}
            )
            .is_err()
        );
    }

    #[test]
    fn draft_output_same_for_any_thread_count_and_recomputes() {
        let c = cfg();
        let (d1, d3) = (tmp("draft1"), tmp("draft3"));
        let n1 = draftsim::run_all(&c, data(), &Provenance::default(), &d1, 1).unwrap();
        let n3 = draftsim::run_all(&c, data(), &Provenance::default(), &d3, 3).unwrap();
        assert_eq!(n1, n3);
        for f in [
            "value_table.csv",
            "draft_actions.csv",
            "draft_runners.csv",
            "draft_matches.csv",
            "draft_summary.csv",
        ] {
            assert_eq!(
                std::fs::read(d1.join(f)).unwrap(),
                std::fs::read(d3.join(f)).unwrap(),
                "{f}"
            );
        }
        // Match results from the runner rows.
        let mut per: BTreeMap<(String, String, String, u32), BTreeMap<u32, [i32; 2]>> =
            BTreeMap::new();
        for r in read_csv(&d1.join("draft_runners.csv")) {
            assert_eq!(r["engine_oonige"] == "1", r["style"] == "runaway");
            if r["arm"] == "ban" {
                assert_eq!(r["style"] != "runaway", true);
            }
            let k = (
                r["arm"].clone(),
                r["format"].clone(),
                r["matchup"].clone(),
                r["match"].parse().unwrap(),
            );
            per.entry(k)
                .or_default()
                .entry(r["race_no"].parse().unwrap())
                .or_default()[(r["team"] == "B") as usize] += r["points"].parse::<i32>().unwrap();
        }
        let ms = read_csv(&d1.join("draft_matches.csv"));
        assert_eq!(ms.len(), per.len());
        for m in ms {
            let rs = &per[&(
                m["arm"].clone(),
                m["format"].clone(),
                m["matchup"].clone(),
                m["match"].parse().unwrap(),
            )];
            assert!(["Barb", "Arabian", "Turk"].contains(&m["goddess"].as_str()));
            let o = play_match(&c.rules, |i| rs[&(i as u32 + 1)]);
            assert_eq!(o.races_played, rs.len());
            assert_eq!(o.points[0].to_string(), m["points_a"]);
            assert_eq!(o.winner.map_or("draw", |t| t.label()), m["winner"]);
            assert_eq!(m["lineup_a"].split(';').count(), 5);
        }
    }

    #[test]
    fn outfits_of_one_character_are_separate_umas() {
        let mut c = cfg();
        let mut alt = c.roster[0].clone();
        alt.card_id += 1;
        alt.name.push_str(" (alt)");
        c.roster.push(alt);
        c.validate().unwrap();
        let alt_i = c.roster.len() - 1;
        let st = draftsim::DraftState {
            banned: vec![0],
            ..Default::default()
        };
        let avail = st.available_umas(&c);
        assert!(!avail.contains(&0));
        assert!(avail.contains(&alt_i), "the other outfit stays draftable");
    }

    #[test]
    fn global_roster_is_per_outfit_with_four_runaways() {
        let text = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("configs/draft5v5/draft_global_smoke.json"),
        )
        .unwrap();
        let c: DraftConfig = serde_json::from_str(&text).unwrap();
        c.validate().unwrap();
        assert_eq!(c.roster.len(), 119);
        let mut cards: Vec<i32> = c.roster.iter().map(|u| u.card_id).collect();
        cards.sort();
        cards.dedup();
        assert_eq!(cards.len(), 119);
        // One outfit per Runaway Uma, so a match holds at most 4 Runaways.
        let rw: Vec<i32> = c
            .roster
            .iter()
            .filter(|u| u.runaway_capable())
            .map(|u| u.card_id)
            .collect();
        assert_eq!(rw, vec![100201, 106401, 106501, 106601]);
        // Every outfit's builds carry its own unique skill and no other outfit's.
        for u in &c.roster {
            for b in u.builds.values() {
                let own = b
                    .skills
                    .iter()
                    .filter(|s| s.id >= 100_000_000)
                    .all(|s| s.id / 1000 == u.card_id);
                assert!(own, "{}: another outfit's skill", u.name);
            }
        }
    }

    #[test]
    fn config_rejects_small_rosters_and_runaway_skill_on_fronts() {
        let mut c = cfg();
        // 3-ban format: 6 bans + 14 picks = 20 outfits.
        c.roster.truncate(19);
        assert!(c.validate().unwrap_err().contains("outfits"));
        let mut c = cfg();
        let mut dup = c.roster[0].clone();
        dup.name.push_str(" (copy)");
        c.roster.push(dup);
        let e = c.validate().unwrap_err();
        assert!(e.contains("appears twice"), "{e}");
        let mut c = cfg();
        let f = c
            .roster
            .iter_mut()
            .find(|u| u.builds.contains_key(&Style::Front))
            .unwrap();
        f.builds
            .get_mut(&Style::Front)
            .unwrap()
            .skills
            .push(crate::draft::config::SkillSpec {
                id: crate::draft::config::RUNAWAY_SKILL_ID,
                level: 1,
            });
        assert!(c.validate().is_err());
    }
}

#[test]
fn with_runaway_as_front_changes_slot_r_minus_1_only() {
    for r in 1..=5u8 {
        let a = Comp([r, 5 - r, 0, 0, 0]);
        let f = a.with_runaway_as_front().unwrap();
        let (sa, sf) = (a.slots(), f.slots());
        let diff: Vec<usize> = (0..5).filter(|&i| sa[i] != sf[i]).collect();
        assert_eq!(diff, vec![r as usize - 1], "R = {r}");
    }
}

#[test]
fn skill_only_counterfactual_removes_only_the_runaway_skill() {
    use crate::draft::config::Counterfactual;
    let cfg = smoke_config();
    let c = &cfg.courses[2];
    let key = run::race_key(cfg.base_seed, run::TAG_RACE, 2, 3, 0);
    let (a, b) = (Comp([2, 0, 1, 1, 1]), Comp([1, 1, 1, 1, 1]));
    let base = run::build_counterfactual(&cfg, c, a, b, key, Counterfactual::Base, None);
    let so = run::build_counterfactual(&cfg, c, a, b, key, Counterfactual::SkillOnlyAll, None);
    assert_eq!(base.gate_of_slot, so.gate_of_slot);
    for slot in 0..10 {
        let g = base.gate_of_slot[slot];
        let (x, y) = (&base.input.horses[g], &so.input.horses[g]);
        if base.style_of_slot[slot] == Style::Runaway {
            let mut x2 = x.clone();
            x2.skills
                .retain(|s| s.skill_id != crate::draft::config::RUNAWAY_SKILL_ID);
            assert_eq!(
                format!("{x2:?}"),
                format!("{y:?}"),
                "slot {slot}: only 202051 may differ"
            );
            assert_ne!(x.skills.len(), y.skills.len());
        } else {
            assert_eq!(format!("{x:?}"), format!("{y:?}"));
        }
    }
    let res = run::run_race(data(), &cfg.rules, &so);
    assert!(
        res.iter().all(|r| !r.engine_oonige),
        "no Oonige once 202051 is gone"
    );
}

#[test]
fn single_slot_counterfactuals_change_exactly_one_slot() {
    use crate::draft::config::Counterfactual;
    let cfg = smoke_config();
    let c = &cfg.courses[2];
    let key = run::race_key(cfg.base_seed, run::TAG_RACE, 2, 5, 0);
    let (a, b) = (Comp([2, 0, 1, 1, 1]), Comp([1, 1, 1, 1, 1]));
    let base = run::build_counterfactual(&cfg, c, a, b, key, Counterfactual::Base, None);
    let rslots: Vec<usize> = (0..10)
        .filter(|&s| base.style_of_slot[s] == Style::Runaway)
        .collect();
    assert_eq!(rslots.len(), 3);
    for kind in [
        Counterfactual::SkillOnlySlot,
        Counterfactual::FrontBuildSlot,
    ] {
        for &t in &rslots {
            let cf = run::build_counterfactual(&cfg, c, a, b, key, kind, Some(t));
            assert_eq!(cf.gate_of_slot, base.gate_of_slot);
            assert_eq!(cf.input.random_seed, base.input.random_seed);
            for slot in 0..10 {
                let g = base.gate_of_slot[slot];
                let same =
                    format!("{:?}", base.input.horses[g]) == format!("{:?}", cf.input.horses[g]);
                assert_eq!(same, slot != t, "{kind:?} target {t} slot {slot}");
            }
        }
    }
    // All-slot kinds change every Runaway slot and nothing else.
    let all = run::build_counterfactual(&cfg, c, a, b, key, Counterfactual::SkillOnlyAll, None);
    for slot in 0..10 {
        let g = base.gate_of_slot[slot];
        let same = format!("{:?}", base.input.horses[g]) == format!("{:?}", all.input.horses[g]);
        assert_eq!(same, !rslots.contains(&slot));
    }
    // Old config names still parse.
    let k: Counterfactual = serde_json::from_str("\"skill_only\"").unwrap();
    assert_eq!(k, Counterfactual::SkillOnlyAll);
}

#[test]
fn per_horse_rng_keeps_other_horses_draws_when_one_horse_changes() {
    use crate::draft::config::Counterfactual;
    let cfg = smoke_config();
    let c = &cfg.courses[2];
    let (a, b) = (Comp([1, 1, 1, 1, 1]), Comp([0, 2, 1, 1, 1]));
    let mut shared_shifted = 0;
    for rep in 0..10 {
        let key = run::race_key(cfg.base_seed, run::TAG_RACE, 2, rep, 0);
        let delays = |kind, per_horse: bool| {
            let mut s = run::build_counterfactual(&cfg, c, a, b, key, kind, None);
            if per_horse {
                s = s.per_horse_rng();
            }
            run::run_race(data(), &cfg.rules, &s)
                .iter()
                .map(|r| (r.style, r.start_delay))
                .collect::<Vec<_>>()
        };
        let (pb, ps) = (
            delays(Counterfactual::Base, true),
            delays(Counterfactual::SkillOnlyAll, true),
        );
        for i in 1..10 {
            assert_eq!(
                pb[i].1.to_bits(),
                ps[i].1.to_bits(),
                "rep {rep} slot {i}: per-horse start delay moved"
            );
        }
        let (sb, ss) = (
            delays(Counterfactual::Base, false),
            delays(Counterfactual::SkillOnlyAll, false),
        );
        shared_shifted += (1..10).any(|i| sb[i].1.to_bits() != ss[i].1.to_bits()) as u32;
    }
    // The game's shared RNG shifts other horses' draws (A5-02); report, do not require.
    eprintln!("shared RNG: other horses' start delays shifted in {shared_shifted}/10 races");
}

#[test]
fn rng_interventions_resalt_only_runaways() {
    let mut cfg = smoke_config();
    cfg.courses.truncate(1);
    cfg.arms.retain(|a| !a.runaway_ban);
    cfg.compositions = CompSel::List(vec!["R1F0P2L1E1".into()]);
    cfg.opponents = CompSel::List(vec!["R0F1P2L1E1".into()]);
    cfg.races = None;
    cfg.matches = None;
    cfg.match_rng_interventions = None;
    cfg.stamina_solver = None;
    cfg.rng_interventions = Some(crate::draft::config::RngInterventionBlock {
        reps: 3,
        variants: 2,
        draw_log: false,
    });
    let out = tmp("rngint");
    experiment::run(&cfg, data(), &Provenance::default(), &out, 2).unwrap();
    let rows = read_csv(&out.join("rng_intervention_runners.csv"));
    assert_eq!(rows.len(), 3 * 3 * 10);
}

#[test]
fn per_horse_rng_attributes_every_draw_to_a_horse() {
    let cfg = smoke_config();
    for (ci, c) in cfg.courses.iter().enumerate() {
        let key = run::race_key(cfg.base_seed, run::TAG_RACE, ci as u64, 0, 0);
        let s = run::build_race(&cfg, c, Comp([2, 0, 1, 1, 1]), Comp([1, 1, 1, 1, 1]), key)
            .per_horse_rng();
        let mut race =
            crate::sim::race::init_per_horse_rng(&s.input, data(), s.rng_salts.as_ref().unwrap());
        crate::sim::tick::run(&mut race);
        let ph = race.rng.per_horse.as_ref().unwrap();
        assert!(race.rng.draws() > 0);
        assert_eq!(
            ph.unowned_draws, 0,
            "{}: draws made outside any horse's update",
            c.name
        );
        assert_eq!(race.rng.random.draws, 0, "{}: shared stream used", c.name);
    }
}

mod draft_rules {
    use super::*;
    use crate::draft::draftsim::{self, DraftConfig};

    fn cfg() -> DraftConfig {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/configs/draft5v5/draft_smoke.json"
        ))
        .unwrap();
        let mut c = DraftConfig::from_json(&s).unwrap();
        c.matches = 6;
        c.value_table.races_per_map = 30;
        c
    }

    #[test]
    fn arabian_rules_raise_the_right_limits() {
        use draftsim::{ArabianRule, DraftState, Goddess};
        let mut c = cfg();
        let classes = vec![(2usize, false), (1usize, true)];
        let st = |tb| DraftState {
            goddess: Some(Goddess::Arabian),
            tiebreaker: tb,
            ..Default::default()
        };
        let cases = [
            (ArabianRule::DistanceOnly, 0, (3, [2, 2, 3, 2])),
            (ArabianRule::DistanceOnly, 1, (3, [2, 3, 2, 2])),
            (ArabianRule::DistanceAndDirt, 0, (3, [2, 2, 3, 2])),
            (ArabianRule::DistanceAndDirt, 1, (4, [2, 3, 2, 2])),
            (ArabianRule::DirtInsteadOfDistance, 0, (3, [2, 2, 3, 2])),
            (ArabianRule::DirtInsteadOfDistance, 1, (4, [2, 2, 2, 2])),
        ];
        for (rule, tb, want) in cases {
            c.map_rules.arabian = rule;
            assert_eq!(
                draftsim::map_limits(&c, &classes, &st(tb)),
                want,
                "{rule:?} tiebreaker {tb}"
            );
        }
        // The default is the Drafter client's rule: a Dirt tiebreaker raises only the Dirt cap.
        assert_eq!(ArabianRule::default(), ArabianRule::DirtInsteadOfDistance);
        let none = DraftState {
            goddess: Some(Goddess::Barb),
            tiebreaker: 1,
            ..Default::default()
        };
        assert_eq!(draftsim::map_limits(&c, &classes, &none), (3, [2, 2, 2, 2]));
    }

    #[test]
    fn tiebreaker_weights_follow_the_client_defaults() {
        use draftsim::{Rng, TiebreakerWeights};
        let w = TiebreakerWeights::default();
        assert_eq!(w.weight((0, true)), 0.0, "dirt sprint excluded");
        assert_eq!(w.weight((1, true)), 0.5);
        assert_eq!(w.weight((0, false)), 1.0);
        let u = TiebreakerWeights {
            exclude_dirt_sprint: false,
            dirt_weight: 1.0,
        };
        assert_eq!(u.weight((0, true)), 1.0);
        // Draws follow the weights: [turf, dirt mile, dirt sprint] = [1, 0.5, 0].
        let mut rng = Rng::new(7);
        let mut n = [0u32; 3];
        for _ in 0..30_000 {
            n[rng.weighted(&[1.0, 0.5, 0.0])] += 1;
        }
        assert_eq!(n[2], 0);
        let share = n[0] as f64 / 30_000.0;
        assert!((share - 2.0 / 3.0).abs() < 0.015, "turf share {share}");
    }

    #[test]
    fn coin_flip_and_common_map_reference_pair_across_arms() {
        let mut c = cfg();
        c.matches = 16;
        c.value_table.races_per_map = 20;
        let d = tmp("coinflip");
        draftsim::run_all(&c, data(), &Provenance::default(), &d, 4).unwrap();
        let ms = read_csv(&d.join("draft_matches.csv"));
        // The coin flip gives both first sides, and it is the same per (matchup, match) in every arm and format.
        let mut first: BTreeMap<(String, String), String> = BTreeMap::new();
        let mut seen = std::collections::BTreeSet::new();
        for m in &ms {
            seen.insert(m["first_side"].clone());
            let k = (m["matchup"].clone(), m["match"].clone());
            let f = first.entry(k).or_insert_with(|| m["first_side"].clone());
            assert_eq!(*f, m["first_side"]);
        }
        assert_eq!(seen.len(), 2, "both sides pick first sometimes");
        // Strategic map policies read the same reference table in both arms, so with the same draws the map picks
        // match across arms whenever the matchup uses map preferences only (A5-05).
        let acts = read_csv(&d.join("draft_actions.csv"));
        let maps_of = |arm: &str, fmt: &str, mu: &str, m: &str| -> Vec<String> {
            acts.iter()
                .filter(|a| {
                    a["arm"] == arm
                        && a["format"] == fmt
                        && a["matchup"] == mu
                        && a["match"] == m
                        && (a["action"] == "PickMap" || a["action"] == "VetoMap")
                })
                .map(|a| a["target"].clone())
                .collect()
        };
        let mut compared = 0;
        for m in ms.iter().filter(|m| m["arm"] == "open") {
            let (o, b) = (
                maps_of("open", &m["format"], &m["matchup"], &m["match"]),
                maps_of("ban", &m["format"], &m["matchup"], &m["match"]),
            );
            assert_eq!(
                o, b,
                "{} {} match {}: map phase differs across arms",
                m["format"], m["matchup"], m["match"]
            );
            compared += 1;
        }
        assert!(compared > 0);
        // Fallback exposure: one row per other-Runaway count plus an "all" row per arm, and "all" sums the rest.
        let src = read_csv(&d.join("value_sources.csv"));
        assert_eq!(src.len(), c.arms.len() * (draftsim::K_BUCKETS + 1));
        for arm in ["open", "ban"] {
            let rows: Vec<_> = src.iter().filter(|r| r["arm"] == arm).collect();
            let num = |r: &std::collections::HashMap<String, String>, f: &str| {
                r[f].parse::<u64>().unwrap()
            };
            for f in ["exact", "pooled_k3plus", "map_mean", "default"] {
                let per_k: u64 = rows
                    .iter()
                    .filter(|r| r["other_runaways"] != "all")
                    .map(|r| num(r, f))
                    .sum();
                let all = rows.iter().find(|r| r["other_runaways"] == "all").unwrap();
                assert_eq!(per_k, num(all, f), "{arm} {f}");
            }
        }
    }

    #[test]
    fn targeted_value_table_fills_feasible_strata_only() {
        let mut c = cfg();
        c.maps.truncate(1);
        c.value_table.focal_per_stratum = Some(3);
        c.value_table.races_per_map = 5_000;
        for (ai, arm) in c.arms.iter().enumerate() {
            let r_max = draftsim::max_runaways_in_race(&c, arm);
            let t = draftsim::build_value_table_rep(&c, data(), ai, 4, 0);
            assert!(
                t.races < 5_000,
                "{}: stopped early ({} races)",
                arm.name,
                t.races
            );
            let mut infeasible_seen = 0u64;
            for (i, v) in t.variants.iter().enumerate() {
                for k in 0..draftsim::K_BUCKETS {
                    let n = t.cell_n(i, 0, k);
                    if draftsim::feasible_stratum(&c, *v, k, r_max) {
                        assert!(n >= 3, "{} {:?} k={k}: {n} < 3", arm.name, v);
                    } else {
                        infeasible_seen += n;
                    }
                }
            }
            assert_eq!(
                infeasible_seen, 0,
                "{}: infeasible strata got samples",
                arm.name
            );
            if arm.runaway_ban {
                assert_eq!(r_max, 0);
            }
        }
    }

    #[test]
    fn replicate_value_tables_use_disjoint_seeds_and_are_all_written() {
        let mut c = cfg();
        c.value_table.races_per_map = 10;
        c.value_table.replicates = 2;
        c.value_table.policy_replicate = 1;
        let keys = |rep| -> std::collections::BTreeSet<u64> {
            (0..c.maps.len())
                .flat_map(|m| (0..10).map(move |r| (m, r)))
                .map(|(m, r)| draftsim::value_seed_key(&c, rep, m, r))
                .collect()
        };
        let (a, b) = (keys(0), keys(1));
        assert_eq!(a.len(), c.maps.len() * 10);
        assert!(a.is_disjoint(&b));
        let draft: std::collections::BTreeSet<u64> = (0..c.matches)
            .flat_map(|m| (0..c.rules.max_races as usize).map(move |k| (m, k)))
            .map(|(m, k)| draftsim::draft_seed_key(&c, m, k))
            .collect();
        assert!(draft.is_disjoint(&a) && draft.is_disjoint(&b));
        let mut bad = c.clone();
        bad.value_table.policy_replicate = 2;
        assert!(bad.validate().is_err());
        c.matches = 2;
        let d = tmp("replicates");
        draftsim::run_all(&c, data(), &Provenance::default(), &d, 4).unwrap();
        let vt = read_csv(&d.join("value_table.csv"));
        for arm in ["open", "ban"] {
            for rep in ["0", "1"] {
                assert!(
                    vt.iter().any(|r| r["arm"] == arm && r["replicate"] == rep),
                    "{arm} rep {rep}"
                );
            }
        }
    }
}

#[test]
fn chunked_run_resumes_and_merges_to_the_unchunked_output() {
    let mut cfg = smoke_config();
    cfg.races.as_mut().unwrap().reps = 2;
    if let Some(m) = &mut cfg.matches {
        m.count = 2;
    }
    if let Some(c) = &mut cfg.counterfactuals {
        c.reps = 2;
    }
    if let Some(r) = &mut cfg.rng_interventions {
        r.reps = 2;
    }
    let mut prov = Provenance::default();
    prov.push("label", "chunk-test");
    let (whole, chunked) = (tmp("chunk_whole"), tmp("chunk_parts"));
    let n_whole = experiment::run(&cfg, data(), &prov, &whole, 3).unwrap();
    // First session: stop after chunk 2 of 5 by running parts by hand, then leave a half-written chunk 3.
    std::fs::create_dir_all(chunked.join("chunks")).unwrap();
    std::fs::write(
        chunked.join(experiment::RUN_HEADER_FILE),
        format!("{}# chunks=5\n", prov.header()),
    )
    .unwrap();
    let mut first = 0;
    for k in 0..2 {
        let d = chunked.join("chunks").join(format!("{k:04}"));
        first += experiment::run_part(&cfg, data(), &prov, &d, 2, Some((k, 5))).unwrap();
    }
    std::fs::create_dir_all(chunked.join("chunks/0002.tmp")).unwrap();
    std::fs::write(chunked.join("chunks/0002.tmp/race_runners.csv"), "garbage").unwrap();
    // Resume: chunks 0-1 are skipped, 2 is redone, all are merged.
    let mut seen = Vec::new();
    let rest = experiment::run_chunked(&cfg, data(), &prov, &chunked, 2, 5, None, |k, _, _, _| {
        seen.push(k)
    })
    .unwrap();
    assert_eq!(seen, vec![2, 3, 4]);
    assert_eq!(first + rest, n_whole);
    let mut files: Vec<String> = std::fs::read_dir(&whole)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|f| f.ends_with(".csv"))
        .collect();
    files.sort();
    assert!(files.len() >= 5, "{files:?}");
    for f in &files {
        assert_eq!(
            std::fs::read(whole.join(f)).unwrap(),
            std::fs::read(chunked.join(f)).unwrap(),
            "{f}"
        );
    }
    // Split over two machines: each runs half, the chunk folders are copied together, a resume merges.
    let (m1, m2) = (tmp("chunk_m1"), tmp("chunk_m2"));
    experiment::run_chunked(
        &cfg,
        data(),
        &prov,
        &m1,
        2,
        5,
        Some((0, 3)),
        |_, _, _, _| {},
    )
    .unwrap();
    experiment::run_chunked(
        &cfg,
        data(),
        &prov,
        &m2,
        2,
        5,
        Some((3, 5)),
        |_, _, _, _| {},
    )
    .unwrap();
    assert!(
        !m1.join("race_runners.csv").exists(),
        "no merge before every chunk is there"
    );
    for k in 3..5 {
        std::fs::rename(
            m2.join("chunks").join(format!("{k:04}")),
            m1.join("chunks").join(format!("{k:04}")),
        )
        .unwrap();
    }
    assert_eq!(
        experiment::run_chunked(&cfg, data(), &prov, &m1, 2, 5, None, |_, _, _, _| {}).unwrap(),
        0
    );
    for f in &files {
        assert_eq!(
            std::fs::read(whole.join(f)).unwrap(),
            std::fs::read(m1.join(f)).unwrap(),
            "split {f}"
        );
    }
    // A resume with another header (changed config, binary, data or chunk count) is refused.
    assert!(
        experiment::run_chunked(&cfg, data(), &prov, &chunked, 2, 4, None, |_, _, _, _| {})
            .is_err()
    );
}

#[test]
fn allocated_seeds_are_distinct_and_ranges_are_checked() {
    // permute31 is a bijection of [0, 2^31): no repeats over a block, every value in range.
    let mut seen = std::collections::HashSet::new();
    for i in 0..200_000u64 {
        let s = run::permute31(i);
        assert!(s >= 0);
        assert!(seen.insert(s), "repeat at {i}");
    }
    assert_eq!(
        run::engine_seed(run::alloc_key(7, 12345)),
        run::permute31(12345)
    );
    // Overlapping or oversized ranges are refused.
    let (_, bad) = experiment::seed_audit(&[("a".into(), 0, 100), ("b".into(), 100, 50)]);
    assert_eq!(bad, 0);
    let (_, bad) = experiment::seed_audit(&[("a".into(), 0, 100), ("b".into(), 99, 50)]);
    assert_eq!(bad, 1);
    let (_, bad) = experiment::seed_audit(&[("a".into(), (1 << 31) - 10, 11)]);
    assert_eq!(bad, 1);
    // A config's domains are disjoint, and keys follow course_set_id, not config order.
    let mut cfg = smoke_config();
    let (_, bad) = experiment::seed_audit(&experiment::seed_domains(&cfg));
    assert_eq!(bad, 0);
    let k = |c: &Config, id: i32| {
        let ci = c
            .courses
            .iter()
            .position(|x| x.course_set_id == id)
            .unwrap();
        experiment::race_seed_key(c, ci, 3)
    };
    let id = cfg.courses[1].course_set_id;
    let before = k(&cfg, id);
    cfg.courses.reverse();
    assert_eq!(k(&cfg, id), before);
    // Two stages with the same offset overlap; a shifted offset clears it.
    let mut stage2 = smoke_config();
    let mut all = experiment::seed_domains(&cfg);
    all.extend(experiment::seed_domains(&stage2));
    assert!(experiment::seed_audit(&all).1 > 0);
    stage2.seed_offset = 1 << 20;
    let mut all = experiment::seed_domains(&cfg);
    all.extend(experiment::seed_domains(&stage2));
    assert_eq!(experiment::seed_audit(&all).1, 0);
    let mut dup = smoke_config();
    dup.courses[1].course_set_id = dup.courses[0].course_set_id;
    assert!(dup.validate().unwrap_err().contains("course_set_id"));
}

#[test]
fn match_rng_interventions_replay_fixed_keys_and_stop_independently() {
    use crate::draft::config::MatchRngInterventionBlock;
    let mut cfg = smoke_config();
    cfg.races = None;
    cfg.counterfactuals = None;
    cfg.rng_interventions = None;
    cfg.compositions = CompSel::List(vec!["R2F1P1L1E0".into()]);
    cfg.opponents = CompSel::List(vec!["R1F1P1L1E1".into(), "R0F2P1L1E1".into()]);
    if let Some(m) = &mut cfg.matches {
        m.count = 1;
    }
    cfg.match_rng_interventions = Some(MatchRngInterventionBlock {
        matches: 4,
        variants: 3,
    });
    cfg.validate().unwrap();
    let d = tmp("match_rng");
    experiment::run(&cfg, data(), &Provenance::default(), &d, 3).unwrap();
    let ms = read_csv(&d.join("match_rng_matches.csv"));
    let rs = read_csv(&d.join("match_rng_runners.csv"));
    let open_cells = ms
        .iter()
        .map(|r| (r["arm"].clone(), r["comp_b"].clone()))
        .collect::<std::collections::BTreeSet<_>>();
    assert!(
        open_cells.iter().all(|(a, _)| a == "open"),
        "ban arm has no Runaways"
    );
    assert_eq!(ms.len(), open_cells.len() * 4 * 4);
    let mut keys: BTreeMap<(String, String), String> = BTreeMap::new();
    for m in &ms {
        let id = (m["comp_b"].clone(), m["match"].clone());
        let k = keys.entry(id).or_insert_with(|| m["race_keys"].clone());
        assert_eq!(
            k, &m["race_keys"],
            "every variant replays the same pre-generated keys"
        );
        let n = rs
            .iter()
            .filter(|r| {
                r["comp_b"] == m["comp_b"]
                    && r["match"] == m["match"]
                    && r["variant"] == m["variant"]
            })
            .count();
        let played: usize = m["races_played"].parse().unwrap();
        assert_eq!(n, played * 10, "each trajectory stops on its own");
        let (pa, pb): (i32, i32) = (
            m["points_a"].parse().unwrap(),
            m["points_b"].parse().unwrap(),
        );
        assert!(pa.max(pb) >= 25 || played == 7);
    }
    for r in &rs {
        let list = &keys[&(r["comp_b"].clone(), r["match"].clone())];
        let k: usize = r["race"].parse().unwrap();
        assert_eq!(list.split(';').nth(k - 1).unwrap(), r["race_key"]);
    }
}

#[test]
fn draw_log_has_stable_ids_and_flags_only_runaway_streams() {
    let mut cfg = smoke_config();
    cfg.courses.truncate(1);
    cfg.arms.retain(|a| !a.runaway_ban);
    cfg.compositions = CompSel::List(vec!["R1F0P2L1E1".into()]);
    cfg.opponents = CompSel::List(vec!["R0F1P2L1E1".into()]);
    cfg.races = None;
    cfg.matches = None;
    cfg.match_rng_interventions = None;
    cfg.counterfactuals = None;
    cfg.stamina_solver = None;
    let block = |log| crate::draft::config::RngInterventionBlock {
        reps: 2,
        variants: 2,
        draw_log: log,
    };
    cfg.rng_interventions = Some(block(false));
    let plain = tmp("draws_off");
    experiment::run(&cfg, data(), &Provenance::default(), &plain, 2).unwrap();
    cfg.rng_interventions = Some(block(true));
    let logged = tmp("draws_on");
    experiment::run(&cfg, data(), &Provenance::default(), &logged, 2).unwrap();
    // Logging never changes a race.
    assert_eq!(
        std::fs::read(plain.join("rng_intervention_runners.csv")).unwrap(),
        std::fs::read(logged.join("rng_intervention_runners.csv")).unwrap()
    );
    let draws = read_csv(&logged.join("rng_draws.csv"));
    assert!(draws.len() > 100);
    // Draw IDs: per (race, stream) the indices run 0, 1, 2, ... in order.
    let mut next: BTreeMap<(String, String, String), u64> = BTreeMap::new();
    for d in &draws {
        let k = (d["rep"].clone(), d["variant"].clone(), d["stream"].clone());
        let n = next.entry(k).or_insert(0);
        assert_eq!(d["draw_index"].parse::<u64>().unwrap(), *n);
        *n += 1;
        let hit = d["intervened"] == "1";
        let own = d["recipient_style"] == "runaway"
            && d["stream"] == format!("horse{}", d["recipient_slot"]);
        assert_eq!(hit, own && d["variant"] != "0");
        assert!(!d["phase"].is_empty() && d["phase"] != "unknown");
    }
    assert!(draws.iter().any(|d| d["intervened"] == "1"));
    assert!(draws.iter().any(|d| d["frame"] == "0") && draws.iter().any(|d| d["frame"] != "0"));
}

#[test]
fn unknown_skills_are_refused() {
    assert!(run::check_skills_known(data(), [("x", 202051)]).is_ok());
    let e = run::check_skills_known(data(), [("Daiichi Ruby", 100851), ("y", 202542)]).unwrap_err();
    assert!(e.contains("100851") && e.contains("202542"), "{e}");
}

mod study {
    use super::*;
    use crate::draft::draftsim::{self, DraftConfig, Rng};
    use crate::draft::study;

    fn cfg() -> DraftConfig {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/configs/draft5v5/draft_smoke.json"
        ))
        .unwrap();
        let mut c = DraftConfig::from_json(&s).unwrap();
        c.matches = 0;
        c.value_table.races_per_map = 40;
        c.value_table.replicates = 2;
        let d = |p1, p2, p4| study::DomainSizes {
            p1_blocks: p1,
            p2_matches: p2,
            p4_matches: p4,
        };
        c.study = Some(study::StudySpec {
            arm: "open".into(),
            format: "2ban".into(),
            policy: "greedy".into(),
            k: Some(1),
            shortlist_factor: 1,
            course_weights: Default::default(),
            cal_select: d(2, 0, 2),
            cal_confirm: d(2, 2, 2),
            main: d(2, 2, 2),
            p2_reruns: 2,
            p3_drafts: 3,
            p3_arm: None,
            recovery_off_courses: Vec::new(),
            own_skills_off: false,
            p4_veto: study::P4Veto::Lineup,
            eq_match_builds: false,
        });
        c.validate().unwrap();
        c
    }

    #[test]
    fn blind_veto_drops_alt_veto_and_never_moves_the_veto() {
        let mut c = cfg();
        c.study.as_mut().unwrap().p4_veto = study::P4Veto::Blind;
        let prov = Provenance::default();
        let d = tmp("study_blind");
        study::run_stage(&c, data(), &prov, &d, 2, "all").unwrap();
        let f = files(&d);
        let sel: study::Selection = serde_json::from_slice(&f["selection.json"]).unwrap();
        assert!(
            sel.counters.iter().all(|x| x != "alt_veto"),
            "{:?}",
            sel.counters
        );
        for name in ["p4_cal_select.csv", "p4_main.csv"] {
            for r in read_csv(&d.join(name)) {
                assert_ne!(r["policy"], "alt_veto");
                assert!(!r["action"].starts_with("veto:"), "{r:?}");
            }
        }
        // Retained-outfit P3 reruns the same drafts; a mask that keeps every member reproduces p3_main.csv.
        study::run_stage(&c, data(), &prov, &d, 2, "p3retained").unwrap();
        let rep = std::fs::read_to_string(d.join("p3_retained_report.txt")).unwrap();
        let (a, b) = (
            read_csv(&d.join("p3_main.csv")),
            read_csv(&d.join("p3_main_retained.csv")),
        );
        assert_eq!(a.len(), b.len());
        if rep.contains("masks unchanged") {
            assert_eq!(a, b);
        }
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(
                (&x["draft"], &x["step"], &x["pre_ban"]),
                (&y["draft"], &y["step"], &y["pre_ban"])
            );
            assert_eq!(x["changed_runaway"], y["changed_runaway"]);
        }
        assert!(study::run_stage(&c, data(), &prov, &d, 2, "p3retained").is_err());
        // Lineup mode keeps the old menu.
        assert_eq!(
            cfg().study.unwrap().counter_menu().len(),
            study::COUNTERS.len()
        );
        assert_eq!(
            c.study.unwrap().counter_menu(),
            vec!["none", "bench_swap", "role_swap"]
        );
    }

    fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name().to_string_lossy().ends_with(".csv")
                    || e.file_name() == "selection.json"
            })
            .map(|e| {
                (
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read(e.path()).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn study_seed_domains_are_disjoint_and_follow_the_draft_domains() {
        let c = cfg();
        let ds = draftsim::seed_domains(&c);
        let names: Vec<&str> = ds.iter().map(|d| d.0.as_str()).collect();
        assert_eq!(
            &names[..3],
            &["value_table", "draft_races", "CAL_SELECT.p1"]
        );
        assert_eq!(names.len(), 2 + 9 + 1);
        assert_eq!(*names.last().unwrap(), "MAIN.p3");
        let (_, bad) = experiment::seed_audit(&ds);
        assert_eq!(bad, 0);
        assert_eq!(ds[2].2, c.maps.len() as u64 * 2);
        assert_eq!(ds[4].2, 2 * c.rules.max_races as u64);
    }

    #[test]
    fn study_output_same_for_any_thread_count_and_replacements_are_legal() {
        let c = cfg();
        let prov = Provenance::default();
        let (d1, d3) = (tmp("study1"), tmp("study3"));
        study::run_stage(&c, data(), &prov, &d1, 1, "all").unwrap();
        study::run_stage(&c, data(), &prov, &d3, 3, "all").unwrap();
        let (f1, f3) = (files(&d1), files(&d3));
        assert!(f1.contains_key("p1_main.csv") && f1.contains_key("p3_main.csv"));
        assert_eq!(f1, f3);
        let sel: study::Selection = serde_json::from_slice(&f1["selection.json"]).unwrap();
        assert_eq!(sel.groups.len(), 6);
        assert_eq!(sel.groups[0].name, "runaway");
        assert!(
            sel.groups[0]
                .members
                .iter()
                .all(|r| r.style == Style::Runaway)
        );
        for g in &sel.groups[1..] {
            assert_eq!(g.members.len(), 1);
            assert!(g.members.iter().all(|r| r.style != Style::Runaway));
        }
        for name in ["p1_cal_select.csv", "p1_cal_confirm.csv", "p1_main.csv"] {
            let rows = read_csv(&d1.join(name));
            assert!(!rows.is_empty());
            for r in rows {
                assert_ne!(r["focal"], r["replacement"]);
                assert!(!r["replacement"].ends_with(":runaway"), "{r:?}");
                assert_eq!(
                    r["focal"].ends_with(":runaway"),
                    r["unit"] == "runaway" || r["unit"].ends_with(":runaway")
                );
                for (a, b) in [("team_f", "opp_f"), ("team_r", "opp_r")] {
                    let s: i32 = r[a].parse::<i32>().unwrap() + r[b].parse::<i32>().unwrap();
                    assert_eq!(s, 7, "{r:?}");
                }
            }
        }
        // P4: every group has the no-counter row and at most one other, on the same block.
        for r in read_csv(&d1.join("p4_main.csv")) {
            assert_eq!(r["modified"] == "1", r["action"] != "none");
        }
        // A second select on the same folder is refused.
        assert!(study::run_stage(&c, data(), &prov, &d1, 1, "select").is_err());
    }

    #[test]
    fn recovery_off_removes_the_heal_from_real_kits() {
        // Then representative roster: Oguri Cap (Christmas) late carries several recovery skills.
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/configs/draft5v5/study_then.json"
        ))
        .unwrap();
        let c = DraftConfig::from_json(&s).unwrap();
        let nr = draftsim::without_recovery(data());
        let rec = draftsim::recovery_skill_ids(data());
        let map = c.maps.iter().find(|m| m.course_set_id == 10811).unwrap();
        let lineup: Vec<draftsim::Variant> = c
            .roster
            .iter()
            .enumerate()
            .filter(|(_, u)| {
                u.builds
                    .get(&Style::Late)
                    .is_some_and(|b| b.skills.iter().filter(|k| rec.contains(&k.id)).count() >= 2)
            })
            .take(5)
            .map(|(uma, _)| draftsim::Variant {
                uma,
                style: Style::Late,
            })
            .collect();
        assert_eq!(lineup.len(), 5);
        let (mut hp_on, mut hp_off) = (0.0f64, 0.0f64);
        for key in 0..20u64 {
            for (d, acc) in [(data(), &mut hp_on), (&nr, &mut hp_off)] {
                let res = draftsim::run_lineups(&c, d, &c.arms[0], map, &lineup, &[], key);
                *acc += res.iter().map(|r| r.hp_at_goal as f64).sum::<f64>();
            }
        }
        assert!(
            hp_off < hp_on,
            "HP at goal with recovery {hp_on}, without {hp_off}"
        );
    }

    #[test]
    fn recovery_off_p1_is_paired_with_main_on_its_courses() {
        let nr = draftsim::without_recovery(data());
        assert!(!draftsim::recovery_skill_ids(data()).is_empty());
        // Same recovery skills (still counted as heals), each heal cut to 1/10,000 of max HP.
        assert_eq!(
            draftsim::recovery_skill_ids(&nr),
            draftsim::recovery_skill_ids(data())
        );
        assert!(
            nr.skills
                .values()
                .flat_map(|s| s.details.iter())
                .flat_map(|d| d.abilities.iter())
                .filter(|a| draftsim::is_recovery(a))
                .all(|a| a.float_ability_value == draftsim::RECOVERY_OFF_VALUE)
        );
        let mut c = cfg();
        let ids: Vec<i32> = c.maps.iter().take(2).map(|m| m.course_set_id).collect();
        c.study.as_mut().unwrap().recovery_off_courses = ids.clone();
        c.validate().unwrap();
        let prov = Provenance::default();
        let d = tmp("study_norec");
        study::run_stage(&c, data(), &prov, &d, 2, "all").unwrap();
        let main = read_csv(&d.join("p1_main.csv"));
        let off = read_csv(&d.join("p1_main_norec.csv"));
        assert!(!off.is_empty());
        let key =
            |r: &HashMap<String, String>| (r["map"].clone(), r["block"].clone(), r["unit"].clone());
        let on: BTreeMap<_, _> = main.iter().map(|r| (key(r), r)).collect();
        for r in &off {
            assert!(ids.iter().any(|i| i.to_string() == r["course_set_id"]));
            let m = on[&key(r)];
            assert_eq!(
                (&m["focal"], &m["replacement"]),
                (&r["focal"], &r["replacement"])
            );
        }
        assert_eq!(
            off.len(),
            main.iter()
                .filter(|r| ids.iter().any(|i| i.to_string() == r["course_set_id"]))
                .count()
        );
        let mut bad = c.clone();
        bad.study.as_mut().unwrap().recovery_off_courses = vec![-1];
        assert!(bad.validate().is_err());
    }

    #[test]
    fn own_skills_off_p1_is_paired_with_main_on_every_map() {
        let mut c = cfg();
        super::std_stats::with_equal(&mut c);
        c.study.as_mut().unwrap().own_skills_off = true;
        c.validate().unwrap();
        let prov = Provenance::default();
        let d = tmp("study_ownoff");
        study::run_stage(&c, data(), &prov, &d, 2, "all").unwrap();
        let main = read_csv(&d.join("p1_main.csv"));
        let off = read_csv(&d.join("p1_main_ownoff.csv"));
        assert_eq!(off.len(), main.len());
        let key =
            |r: &HashMap<String, String>| (r["map"].clone(), r["block"].clone(), r["unit"].clone());
        let on: BTreeMap<_, _> = main.iter().map(|r| (key(r), r)).collect();
        for r in &off {
            let m = on[&key(r)];
            assert_eq!(
                (&m["focal"], &m["replacement"]),
                (&r["focal"], &r["replacement"])
            );
        }
        // Different kits, so some paired outcome differs.
        assert!(off.iter().any(|r| {
            let m = on[&key(r)];
            r.iter()
                .any(|(k, v)| k != "seed_key" && m.get(k) != Some(v))
        }));
        let mut bad = cfg();
        bad.study.as_mut().unwrap().own_skills_off = true;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn p3_ablation_records_prebans_and_does_not_change_the_draft() {
        let c = cfg();
        let arm = &c.arms[0];
        let table = draftsim::build_value_table(&c, data(), 0, 4);
        let runaways: Vec<draftsim::Variant> = (0..c.roster.len())
            .filter(|&u| c.roster[u].runaway_capable())
            .map(|u| draftsim::Variant {
                uma: u,
                style: Style::Runaway,
            })
            .collect();
        let groups = vec![runaways];
        let pol = c.policies.iter().find(|p| p.name == "greedy").unwrap();
        for d in 0..4u64 {
            let mk = |ablate| draftsim::Ctx {
                cfg: &c,
                arm,
                format: &c.formats[0],
                table: &table,
                map_table: &table,
                salt: d,
                ablate,
            };
            let a = draftsim::run_draft(&mk(&[]), data(), [pol, pol], &mut Rng::new(d)).unwrap();
            let b =
                draftsim::run_draft(&mk(&groups), data(), [pol, pol], &mut Rng::new(d)).unwrap();
            assert_eq!(a.log, b.log);
            assert!(a.p3.is_empty());
            assert_eq!(b.p3.len(), c.formats[0].ban_steps().len());
            for (_, u, alts) in &b.p3 {
                // Disabling the Runaway roles changes the choice only if a Runaway-only outfit was chosen, or values moved.
                if let Some(x) = alts[0] {
                    assert!(
                        c.roster[x]
                            .styles(false)
                            .iter()
                            .any(|&s| s != Style::Runaway)
                    );
                }
                let _ = u;
            }
        }
    }
}

pub(super) mod std_stats {
    use super::*;
    use crate::draft::draftsim::{self, DraftConfig, StatOverride, StdSolver, Variant};

    fn cfg() -> DraftConfig {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/configs/draft5v5/draft_smoke.json"
        ))
        .unwrap();
        let mut c = DraftConfig::from_json(&s).unwrap();
        c.maps.truncate(9);
        let line = |x: i32| [1500 + x, 1100, 700, 1000];
        c.stat_override = Some(StatOverride {
            label: "test".into(),
            stats: Style::ALL.iter().map(|&s| (s, line(s as i32))).collect(),
            stamina: Default::default(),
            raise_aptitude_from: None,
            aptitude_budget: None,
            aptitude_order: Default::default(),
            lines: None,
            card_lines: Default::default(),
            aptitude_total: None,
            solver: StdSolver {
                reps: 2,
                target_share: 0.9,
                min: 600,
                max: 1200,
                step: 300,
                others_stamina: 1000,
            },
            equal: None,
        });
        c.validate().unwrap();
        c
    }

    /// Equal-build block for every (map, outfit, style) of `c`: kit 0 = two shared skills (main), kit 1 = one skill
    /// (own-off). Base aptitudes are made up so each rule is visible: style [D, B, A, S] -> [B, A, A, A] with raise 2.
    pub(super) fn equal_for(c: &DraftConfig) -> draftsim::EqualKits {
        let mut kit = BTreeMap::new();
        let mut off = BTreeMap::new();
        for m in &c.maps {
            let (mut a, mut b) = (BTreeMap::new(), BTreeMap::new());
            for u in &c.roster {
                a.insert(u.card_id, u.builds.keys().map(|&s| (s, 0usize)).collect());
                b.insert(u.card_id, u.builds.keys().map(|&s| (s, 1usize)).collect());
            }
            kit.insert(m.course_set_id, a);
            off.insert(m.course_set_id, b);
        }
        draftsim::EqualKits {
            label: "test".into(),
            style_raise: 2,
            aptitudes: c
                .roster
                .iter()
                .map(|u| {
                    (
                        u.card_id,
                        draftsim::BaseAptitudes {
                            distance: [3, 4, 5, 6],
                            style: [4, 6, 7, 8],
                            ground: [7, 3],
                        },
                    )
                })
                .collect(),
            kits: vec![vec![[200331, 1], [200012, 1]], vec![[200012, 1]]],
            kit,
            kit_own_off: off,
            own_off: false,
        }
    }

    /// `c` with an equal-build stat override and a full stamina table (800 everywhere).
    pub(super) fn with_equal(c: &mut DraftConfig) {
        let mut o = cfg().stat_override.unwrap();
        o.stamina = c
            .maps
            .iter()
            .map(|m| {
                (
                    m.course_set_id,
                    Style::ALL.iter().map(|&s| (s, 800)).collect(),
                )
            })
            .collect();
        o.equal = Some(equal_for(c));
        c.stat_override = Some(o);
        c.validate().unwrap();
    }

    #[test]
    fn match_build_keeps_one_equal_build_for_the_match() {
        let mut c = cfg();
        with_equal(&mut c);
        let cats: Vec<usize> = c
            .maps
            .iter()
            .map(|m| draftsim::map_class(data(), m).0)
            .collect();
        // A schedule with two maps of one category and one of another: the pair's category is the anchor.
        let (i, j) = (0..c.maps.len())
            .flat_map(|i| (i + 1..c.maps.len()).map(move |j| (i, j)))
            .find(|&(i, j)| cats[i] == cats[j])
            .expect("two maps of one distance category");
        let k = (0..c.maps.len())
            .find(|&k| cats[k] != cats[i])
            .expect("another category");
        let sched = vec![c.maps[k].clone(), c.maps[j].clone(), c.maps[i].clone()];
        let mb = draftsim::MatchBuild::new(data(), &sched).unwrap();
        assert_eq!(mb.anchor.course_set_id, c.maps[j].course_set_id);
        // Stamina: the most any scheduled map needs.
        let o = c.stat_override.as_mut().unwrap();
        o.stamina
            .get_mut(&c.maps[k].course_set_id)
            .unwrap()
            .insert(Style::Pace, 950);
        let o = c.stat_override.clone().unwrap();
        let u = c
            .roster
            .iter()
            .find(|u| u.builds.contains_key(&Style::Pace))
            .unwrap();
        let x = u.horse_input_fixed(
            Style::Pace,
            5,
            true,
            Some(&o),
            None,
            data(),
            &c.maps[i],
            Some(&mb),
        );
        let y = u.horse_input_on(Style::Pace, 5, true, Some(&o), None, data(), &c.maps[j]);
        assert_eq!(x.stamina, 950);
        assert_eq!(y.stamina, 800);
        // Kit and aptitudes are the anchor's, whichever map is run.
        let z = u.horse_input_fixed(
            Style::Pace,
            5,
            true,
            Some(&o),
            None,
            data(),
            &c.maps[k],
            Some(&mb),
        );
        assert_eq!(z.skills.len(), y.skills.len());
        assert_eq!(z.proper_distance, y.proper_distance);
        // Without an equal override the match build is ignored.
        let plain = cfg();
        let p = &plain.roster[0];
        let st = *p.builds.keys().next().unwrap();
        assert_eq!(
            p.horse_input_fixed(st, 5, true, None, None, data(), &c.maps[k], Some(&mb))
                .stamina,
            p.horse_input_on(st, 5, true, None, None, data(), &c.maps[k])
                .stamina
        );
    }

    #[test]
    fn spark_builds_follow_the_aptitude_rule_and_others_do_not() {
        let c = cfg();
        let map = &c.maps[0];
        let (cat, dirt) = draftsim::map_class(data(), map);
        let mut u = c
            .roster
            .iter()
            .find(|u| u.builds.contains_key(&Style::Pace))
            .unwrap()
            .clone();
        {
            let b = u.builds.get_mut(&Style::Pace).unwrap();
            b.proper_distance = [3; 4];
            b.proper_ground = [3, 3];
        }
        let rule = draftsim::AptitudeRule {
            raise_aptitude_from: 3,
            aptitude_budget: Some(4),
            aptitude_order: Default::default(),
        };
        // Not marked: grades as listed, rule or not.
        let x = u.horse_input_on(Style::Pace, 5, true, None, Some(&rule), data(), map);
        assert_eq!(
            (x.proper_distance[cat], x.proper_ground[dirt as usize]),
            (3, 3)
        );
        // Marked: E + E with budget 4 -> A + E (closer first, distance on a tie).
        u.builds.get_mut(&Style::Pace).unwrap().spark = true;
        let y = u.horse_input_on(Style::Pace, 5, true, None, Some(&rule), data(), map);
        assert_eq!(
            (y.proper_distance[cat], y.proper_ground[dirt as usize]),
            (7, 3)
        );
        // Other categories are untouched; without a rule the listed grades run.
        assert!(
            y.proper_distance
                .iter()
                .enumerate()
                .all(|(i, &g)| i == cat || g == 3)
        );
        let z = u.horse_input_on(Style::Pace, 5, true, None, None, data(), map);
        assert_eq!(z.proper_distance[cat], 3);
    }

    #[test]
    fn equal_kits_set_base_aptitudes_and_the_kit() {
        let mut c = cfg();
        with_equal(&mut c);
        let o = c.stat_override.clone().unwrap();
        let map = &c.maps[0];
        let u = c
            .roster
            .iter()
            .find(|u| u.builds.contains_key(&Style::Pace))
            .unwrap();
        let x = u.horse_input_on(Style::Pace, 5, true, Some(&o), None, data(), map);
        assert_eq!(x.proper_running_style, [6, 7, 7, 7]);
        assert_eq!(x.proper_ground, [7, 3]);
        assert_eq!(x.proper_distance, [3, 4, 5, 6]);
        let ids: Vec<i32> = x.skills.iter().map(|k| k.skill_id).collect();
        assert_eq!(ids, vec![200331, 200012]);
        // Spark rule on top of the base grades (E or better -> A, budget 4).
        let mut o2 = o.clone();
        o2.raise_aptitude_from = Some(3);
        o2.aptitude_budget = Some(4);
        let y = u.horse_input_on(Style::Pace, 5, true, Some(&o2), None, data(), map);
        let (cat, dirt) = draftsim::map_class(data(), map);
        assert_eq!(y.proper_distance[cat], 7);
        assert_eq!(y.proper_ground[dirt as usize], 7);
        // Own-off kit.
        let mut o3 = o.clone();
        o3.equal.as_mut().unwrap().own_off = true;
        let z = u.horse_input_on(Style::Pace, 5, true, Some(&o3), None, data(), map);
        assert_eq!(
            z.skills.iter().map(|k| k.skill_id).collect::<Vec<_>>(),
            vec![200012]
        );
        // A missing kit is rejected.
        let mut bad = c.clone();
        let e = bad.stat_override.as_mut().unwrap().equal.as_mut().unwrap();
        e.kit_own_off.remove(&map.course_set_id);
        assert!(bad.validate().is_err());
        let mut bad = c.clone();
        bad.stat_override
            .as_mut()
            .unwrap()
            .equal
            .as_mut()
            .unwrap()
            .style_raise = -1;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn solver_fills_every_cell_and_override_replaces_stats_not_skills() {
        let mut c = cfg();
        let rows = draftsim::solve_std_stamina(&c, data(), 4).unwrap();
        assert_eq!(rows.len(), c.maps.len() * Style::ALL.len());
        // Same answer with one thread (seeded per cell).
        let rows1 = draftsim::solve_std_stamina(&c, data(), 1).unwrap();
        assert!(
            rows.iter()
                .zip(&rows1)
                .all(|(a, b)| a.stamina == b.stamina && a.n == b.n)
        );
        let o = c.stat_override.as_mut().unwrap();
        for r in &rows {
            let v = r.stamina.unwrap_or(o.solver.max);
            assert!((o.solver.min..=o.solver.max).contains(&v));
            o.stamina
                .entry(r.course_set_id)
                .or_default()
                .insert(r.style, v);
        }
        c.validate().unwrap();
        let o = c.stat_override.clone().unwrap();
        let map = &c.maps[0];
        let (ui, u) = c
            .roster
            .iter()
            .enumerate()
            .find(|(_, u)| u.builds.contains_key(&Style::Pace))
            .unwrap();
        let logged = u.horse_input(Style::Pace, 5, true);
        let std = u.horse_input_on(Style::Pace, 5, true, Some(&o), None, data(), map);
        let (sp, sta, ..) = o.line(Style::Pace, map.course_set_id).unwrap();
        assert_eq!(std.speed, sp);
        assert_eq!(std.stamina, sta);
        assert_eq!(std.skills.len(), logged.skills.len());
        // A banned Runaway runs the Front line.
        if let Some(r) = c.roster.iter().find(|u| u.runaway_capable()) {
            let x = r.horse_input_on(Style::Runaway, 5, false, Some(&o), None, data(), map);
            assert_eq!(x.speed, o.line(Style::Front, map.course_set_id).unwrap().0);
        }
        // run_lineups takes the override.
        let v = Variant {
            uma: ui,
            style: Style::Pace,
        };
        let _ = draftsim::run_lineups(&c, data(), &c.arms[0], map, &[v], &[], 7);
        // A partial table is rejected.
        let mut bad = c.clone();
        bad.stat_override
            .as_mut()
            .unwrap()
            .stamina
            .remove(&map.course_set_id);
        assert!(bad.validate().is_err());
        // Aptitude rule: only the map's distance and surface; E..S become A, grades below the threshold stay.
        let mut o2 = o.clone();
        o2.raise_aptitude_from = Some(3);
        let mut c = c.clone();
        for u in c.roster.iter_mut() {
            for b in u.builds.values_mut() {
                b.proper_distance = [2, 4, 8, 6];
                b.proper_ground = [8, 3];
            }
        }
        let mut seen = 0;
        for m in &c.maps {
            let (cat, dirt) = draftsim::map_class(data(), m);
            for u in &c.roster {
                for (&st, b) in &u.builds {
                    let x = u.horse_input_on(st, 5, true, Some(&o2), None, data(), m);
                    let y = u.horse_input_on(st, 5, true, Some(&o), None, data(), m);
                    for (i, (&got, &was)) in
                        x.proper_distance.iter().zip(&b.proper_distance).enumerate()
                    {
                        let want = if i == cat && was >= 3 { 7 } else { was };
                        assert_eq!(got, want);
                        seen += (want != was) as usize;
                    }
                    for (i, (&got, &was)) in
                        x.proper_ground.iter().zip(&b.proper_ground).enumerate()
                    {
                        let want = if i == dirt as usize && was >= 3 {
                            7
                        } else {
                            was
                        };
                        assert_eq!(got, want);
                    }
                    assert_eq!(y.proper_distance, b.proper_distance);
                    assert_eq!(x.skills.len(), y.skills.len());
                }
            }
        }
        assert!(seen > 0, "fixture has no aptitude to raise");
        // Spark budget (grades: 3 E, 5 C, 7 A, 8 S).
        use draftsim::{AptitudeOrder::*, raise_aptitudes as ra};
        assert_eq!(ra(3, 3, 3, Some(4), CloserFirst), (7, 3)); // E medium + E dirt: one to A
        assert_eq!(ra(3, 3, 3, Some(4), Even), (5, 5));
        assert_eq!(ra(4, 6, 3, Some(4), CloserFirst), (7, 7)); // D + B: 3 + 1
        assert_eq!(ra(3, 6, 3, Some(4), CloserFirst), (6, 7)); // surface closer: 1, then 3 of 4 to distance
        assert_eq!(ra(8, 3, 3, Some(4), CloserFirst), (7, 7)); // S -> A costs nothing
        assert_eq!(ra(2, 4, 3, Some(4), CloserFirst), (2, 7)); // F stays
        assert_eq!(ra(3, 3, 3, None, CloserFirst), (7, 7));
        assert_eq!(ra(5, 3, 3, Some(4), Even), (6, 6)); // C + E: E up to C, then one each
        o2.raise_aptitude_from = Some(8);
        let mut bad = c.clone();
        bad.stat_override = Some(o2);
        assert!(bad.validate().is_err());
    }
}

mod next {
    use super::*;
    use crate::draft::draftsim::{self, DraftConfig, Rng, Side, Variant};
    use crate::draft::next::{
        self, DropSpec, Fields, NextSpec, Rung, ScoreSpec, SkillBook, StaminaSpec, TuneSpec,
    };
    use crate::draft::warp::{self, Lineup, LineupSpec, MatchSpec, WarpSpec};

    /// Smoke draft config with equal builds, a 4-grade limit and every next-version block. The roster is copied under
    /// new card ids so that a full field and a draft pool fit.
    fn cfg() -> DraftConfig {
        let s = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/configs/draft5v5/draft_smoke.json"
        ))
        .unwrap();
        let mut c = DraftConfig::from_json(&s).unwrap();
        // Nine maps: no limits per kind, or the draft could run out.
        c.maps.truncate(9);
        c.map_rules.max_dirt = 9;
        c.map_rules.max_per_distance = 9;
        c.matches = 0;
        let base = c.roster.clone();
        for k in 1..=(40 / base.len()) {
            for u in &base {
                let mut u = u.clone();
                u.card_id += 1_000_000 * k as i32;
                u.name = format!("{} {k}", u.name);
                c.roster.push(u);
            }
        }
        super::std_stats::with_equal(&mut c);
        let apt = draftsim::BaseAptitudes {
            distance: [5, 6, 7, 6],
            style: [6, 7, 7, 6],
            ground: [7, 5],
        };
        let o = c.stat_override.as_mut().unwrap();
        o.aptitude_total = Some(4);
        for a in o.equal.as_mut().unwrap().aptitudes.values_mut() {
            *a = apt.clone();
        }
        let plain = [Style::Front, Style::Pace, Style::Late, Style::End];
        let drafted: BTreeMap<_, _> = c
            .roster
            .iter()
            .map(|u| {
                (
                    u.card_id,
                    plain.iter().map(|&s| (s, 1.0)).collect::<BTreeMap<_, _>>(),
                )
            })
            .collect();
        let own = c
            .roster
            .iter()
            .map(|u| {
                (
                    u.card_id,
                    u.builds
                        .keys()
                        .map(|&s| (s, vec![(200352, true)]))
                        .collect(),
                )
            })
            .collect();
        let book = SkillBook {
            // 200332 -> 200331 is one chain.
            skills: BTreeMap::from([
                (202051, [100, 40012, 1]),
                (100011, [0, 9, 1]),
                (200332, [100, 20033, 1]),
                (200331, [250, 20033, 2]),
                (200012, [90, 20001, 1]),
                (200352, [150, 20035, 1]),
                (200162, [80, 20016, 1]),
            ]),
            blocked: Style::ALL
                .iter()
                .map(|&s| {
                    (
                        s,
                        c.maps
                            .iter()
                            .map(|m| (m.course_set_id, vec![200162]))
                            .collect(),
                    )
                })
                .collect(),
            shared: Style::ALL
                .iter()
                .map(|&s| {
                    (
                        s,
                        std::array::from_fn(|_| {
                            vec![(200332, 0.9), (200162, 0.8), (200331, 0.5), (200012, 0.4)]
                        }),
                    )
                })
                .collect(),
            unique: c.roster.iter().map(|u| (u.card_id, 100011)).collect(),
            unique_level: 4,
            inherits: c
                .maps
                .iter()
                .map(|m| {
                    let x = c
                        .roster
                        .iter()
                        .map(|u| (u.card_id, u.builds.keys().map(|&s| (s, vec![])).collect()))
                        .collect();
                    (m.course_set_id, x)
                })
                .collect(),
            own,
        };
        c.next = Some(NextSpec {
            style_mix: plain.iter().map(|&s| (s, 0.25)).collect(),
            drafted: c
                .maps
                .iter()
                .map(|m| (m.course_set_id, drafted.clone()))
                .collect(),
            course_weights: c.maps.iter().map(|m| (m.course_set_id, 1.0)).collect(),
            study_fields: true,
            tune: Some(TuneSpec {
                stat_total: 5000,
                stat_lo: [900, 500, 700, 400, 700],
                stat_hi: [1600, 1200, 1300, 1200, 1300],
                start: Style::ALL
                    .iter()
                    .map(|&s| (s, [1200, 800, 1000, 500, 1000]))
                    .collect(),
                skill_budget: 600,
                rungs: vec![Rung { keep: 3, races: 2 }, Rung { keep: 2, races: 3 }],
                own_rungs: vec![Rung { keep: 24, races: 2 }],
                rounds: 1,
                drop: DropSpec {
                    screen: 2,
                    most: 2,
                    last: 2,
                },
                stamina: StaminaSpec {
                    shifts: vec![-100, 100],
                    course_rungs: vec![Rung { keep: 3, races: 2 }],
                    uma_rungs: vec![Rung { keep: 3, races: 2 }],
                },
                book,
            }),
            score: Some(ScoreSpec {
                first: 2,
                keep: 2,
                second: 2,
            }),
            lineups: Some(LineupSpec {
                types: vec![
                    Lineup {
                        a: [0, 1, 2, 2],
                        b: [0, 1, 2, 2],
                        vs: 0,
                    },
                    Lineup {
                        a: [1, 1, 1, 2],
                        b: [0, 1, 2, 2],
                        vs: 0,
                    },
                    Lineup {
                        a: [0, 2, 1, 2],
                        b: [1, 1, 1, 2],
                        vs: 1,
                    },
                ],
                races: 4,
            }),
            warp: Some(WarpSpec {
                by_mean: 1,
                by_peak: 1,
                peak_share: 0.2,
                races: 3,
            }),
            matches: Some(MatchSpec {
                matches: 3,
                pool: 24,
            }),
        });
        c.conditions = vec![draftsim::ConditionRow {
            season: 1,
            weather: 1,
            ground_condition: 1,
            weight: 1.0,
        }];
        c.validate().unwrap();
        c
    }

    fn all_files(d: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut out = BTreeMap::new();
        let mut todo = vec![d.to_path_buf()];
        while let Some(p) = todo.pop() {
            for e in std::fs::read_dir(&p).unwrap().flatten() {
                if e.path().is_dir() {
                    todo.push(e.path());
                } else {
                    let name = e
                        .path()
                        .strip_prefix(d)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned();
                    out.insert(name, std::fs::read(e.path()).unwrap());
                }
            }
        }
        out
    }

    #[test]
    fn raises_spend_the_total_on_the_closest_aptitude_first() {
        use draftsim::{raise_need, raise_total};
        // Chiyono O: sprint E and Front B need 5 grades, either alone fits in 4.
        assert_eq!(raise_need([3, 7, 6]), 5);
        assert_eq!(raise_need([3, 7, 7]), 4);
        assert_eq!(raise_total([3, 7, 6], 4), [6, 7, 7]);
        assert_eq!(raise_total([3, 7, 7], 4), [7, 7, 7]);
        // S counts as A, and one aptitude never rises by more than 4.
        assert_eq!(raise_need([8, 7, 7]), 0);
        assert_eq!(raise_total([1, 8, 7], 6), [5, 7, 7]);
    }

    #[test]
    fn kits_stay_in_budget_and_a_chain_costs_its_top_skill() {
        let c = cfg();
        let t = c.next.as_ref().unwrap().tune.as_ref().unwrap();
        let who = |s: Style| {
            c.roster
                .iter()
                .find(|u| u.builds.contains_key(&s))
                .unwrap()
                .card_id
        };
        let (card, course) = (who(Style::Pace), c.maps[0].course_set_id);
        let order = [200332, 200162, 200331, 200012];
        let ids = |k: &[[i32; 2]]| k.iter().map(|x| x[0]).collect::<Vec<_>>();
        let k = next::fill_kit(
            &t.book,
            600,
            card,
            Style::Pace,
            course,
            Some(&[200352]),
            &order,
        );
        assert_eq!(k[0], [100011, 4]);
        assert!(
            ids(&k).contains(&200331) && !ids(&k).contains(&200332),
            "{k:?}"
        );
        assert!(!ids(&k).contains(&200162), "blocked skill taken: {k:?}");
        assert_eq!(next::kit_cost(&t.book, &k), 490);
        // The gold no longer fits; the cheaper skill after it still does.
        let k = next::fill_kit(
            &t.book,
            350,
            card,
            Style::Pace,
            course,
            Some(&[200352]),
            &order,
        );
        assert_eq!(next::kit_cost(&t.book, &k), 340);
        let k = next::fill_kit(
            &t.book,
            600,
            who(Style::Runaway),
            Style::Runaway,
            course,
            Some(&[200352]),
            &order,
        );
        assert!(ids(&k).contains(&202051));
        assert!(next::kit_cost(&t.book, &k) <= 600);
    }

    #[test]
    fn stat_tries_keep_the_total_and_the_bounds() {
        let c = cfg();
        let t = c.next.as_ref().unwrap().tune.as_ref().unwrap();
        let start = next::scale_line(
            [1200, 800, 1000, 500, 1000],
            t.stat_total,
            t.stat_lo,
            t.stat_hi,
        );
        let v = next::stat_candidates(start, 50, t, 7);
        assert_eq!((v.len(), v[0]), (50, start));
        for x in &v {
            assert_eq!(x.iter().sum::<i32>(), t.stat_total);
            assert!(
                (0..5).all(|i| (t.stat_lo[i]..=t.stat_hi[i]).contains(&x[i])),
                "{x:?}"
            );
        }
        // More Stamina is paid for by the other four stats.
        let x = next::with_stamina(start, 150, t);
        assert_eq!(
            (x[1], x.iter().sum::<i32>()),
            (start[1] + 150, t.stat_total)
        );
        assert!([0, 2, 3, 4].iter().all(|&i| x[i] <= start[i]));
        assert_eq!(next::with_stamina(start, 0, t), start);
        assert_eq!(next::with_stamina(start, 5000, t)[1], t.stat_hi[1]);
        let share = [(1, 0.9), (2, 0.5), (3, 0.1), (4, 0.05)];
        for o in next::order_candidates(&[1, 2, 3, 4], &share, 12, 3) {
            let mut o = o.clone();
            o.sort();
            assert_eq!(o, [1, 2, 3, 4]);
        }
    }

    #[test]
    fn the_start_build_never_drops_out_of_a_search() {
        // The start build is worst in the first rung and best in the last.
        let rungs = [Rung { keep: 4, races: 2 }, Rung { keep: 2, races: 2 }];
        let (w, log) = next::search(4, &rungs, |r, alive| {
            assert_eq!(alive[0], 0);
            Ok(vec![
                alive
                    .iter()
                    .map(|&i| (if r == 0 { i as i32 } else { 9 - i as i32 }, 0))
                    .collect();
                2
            ])
        })
        .unwrap();
        assert_eq!(w, 0);
        assert_eq!(
            log.iter()
                .filter(|x| x.rung == 1)
                .map(|x| x.candidate)
                .collect::<Vec<_>>(),
            [0, 3]
        );
    }

    #[test]
    fn line_ups_take_the_first_runners_of_each_team() {
        let v = |u| Variant {
            uma: u,
            style: Style::Pace,
        };
        let pool: [[Vec<Variant>; 4]; 2] = std::array::from_fn(|t| {
            std::array::from_fn(|k| (0..5).map(|i| v(100 * t + 10 * k + i)).collect())
        });
        let l = Lineup {
            a: [1, 2, 0, 2],
            b: [0, 1, 3, 1],
            vs: 0,
        };
        let u: Vec<usize> = warp::lineup_field(&l, &pool)
            .iter()
            .map(|x| x.uma)
            .collect();
        assert_eq!(u, [0, 10, 11, 30, 31, 110, 120, 121, 122, 130]);
    }

    #[test]
    fn a_specialist_shows_in_the_peak_not_the_mean() {
        let w = [1.0; 10];
        let steady = [Some(0.2); 10];
        let mut special = [Some(-0.2); 10];
        special[3] = Some(1.0);
        special[9] = None;
        let (a, b) = (
            warp::mean_and_peak(&steady, &w, 0.1),
            warp::mean_and_peak(&special, &w, 0.1),
        );
        assert!((a.0 - 0.2).abs() < 1e-9 && (a.1 - 0.2).abs() < 1e-9);
        assert!((b.0 - (1.0 - 1.6) / 10.0).abs() < 1e-9 && (b.1 - 1.0).abs() < 1e-9);
    }

    #[test]
    fn tools_give_the_same_files_for_any_thread_count_and_after_a_stop() {
        let c = cfg();
        let run = |d: &Path, threads: usize| -> DraftConfig {
            next::tune(&c, data(), "# h\n", "x", &d.join("t"), threads).unwrap();
            let t = DraftConfig::from_json(
                &std::fs::read_to_string(d.join("t/tuned_config.json")).unwrap(),
            )
            .unwrap();
            next::score(&t, data(), "# h\n", d, threads).unwrap();
            warp::lineups(&t, data(), "# h\n", d, threads).unwrap();
            warp::warp(&t, data(), "# h\n", d, threads).unwrap();
            warp::matches(&t, data(), "# h\n", d, threads).unwrap();
            t
        };
        let (d1, d3) = (tmp("next1"), tmp("next3"));
        for d in [&d1, &d3] {
            std::fs::create_dir_all(d.join("t")).unwrap();
        }
        let t = run(&d1, 1);
        run(&d3, 3);
        let f = all_files(&d1);
        assert_eq!(f, all_files(&d3));
        // Files that were lost are made again, the rest is kept.
        let course = c.maps[4].course_set_id;
        for p in [
            format!("lineups/{course}.csv"),
            format!("warp/{course}.csv"),
            "t/tuned_config.json".into(),
            "t/steps/r1-pace-turf-mile-stats.json".into(),
        ] {
            let _ = std::fs::remove_file(d1.join(p));
        }
        run(&d1, 2);
        assert_eq!(f, all_files(&d1));
        // The tuned config keeps every other seed range, and its kits and stats respect the budget.
        let (a, b) = (draftsim::seed_domains(&c), draftsim::seed_domains(&t));
        assert_eq!(a[..b.len()], b[..]);
        let spec = c.next.as_ref().unwrap().tune.as_ref().unwrap();
        let o = t.stat_override.as_ref().unwrap();
        assert!(!o.card_lines.is_empty());
        let own = o.card_lines.values().flat_map(|x| x.values());
        for l in o
            .lines
            .as_ref()
            .unwrap()
            .values()
            .chain(own)
            .flat_map(|x| x.values())
        {
            assert_eq!(l.iter().sum::<i32>(), spec.stat_total);
            assert!(
                (0..5).all(|i| (spec.stat_lo[i]..=spec.stat_hi[i]).contains(&l[i])),
                "{l:?}"
            );
        }
        for k in &o.equal.as_ref().unwrap().kits {
            assert!(next::kit_cost(&spec.book, k) <= spec.skill_budget);
        }
        // Four points for first, two for second, one for third: team A's histogram holds every race.
        for r in read_csv(&d1.join(format!("lineups/{course}.csv"))) {
            assert_eq!(
                (0..8)
                    .map(|i| r[&format!("a{i}")].parse::<u32>().unwrap())
                    .sum::<u32>(),
                4
            );
        }
        // Every style is tested, not only Runaways.
        let styles: std::collections::BTreeSet<String> = read_csv(&d1.join("picks.csv"))
            .into_iter()
            .map(|r| r["style"].clone())
            .collect();
        assert!(styles.len() > 1, "{styles:?}");
        let sum = read_csv(&d1.join("matches_summary.csv"));
        assert!(sum.iter().any(|r| r["measure"] == "change:not_banning"));
    }

    #[test]
    fn drafted_fields_hold_different_realistic_outfits() {
        let c = cfg();
        let f = Fields::new(&c, data(), true).unwrap();
        let mut rng = Rng::new(5);
        for m in 0..c.maps.len() {
            let v = f.draw(&mut rng, Some(m), &Default::default(), 10).unwrap();
            let cards: std::collections::HashSet<i32> =
                v.iter().map(|x| c.roster[x.uma].card_id).collect();
            assert_eq!(cards.len(), 10);
            assert!(v.iter().all(|x| x.style != Style::Runaway));
        }
    }

    #[test]
    fn a_banned_or_vetoed_pick_never_runs_and_a_kept_one_always_does() {
        let c = cfg();
        let f = Variant {
            uma: (0..c.roster.len())
                .find(|&u| c.roster[u].runaway_capable())
                .unwrap(),
            style: Style::Runaway,
        };
        // The pick is best on map 0 and worst on map 1.
        let g: warp::Gains = (0..c.roster.len())
            .flat_map(|u| {
                c.roster[u]
                    .builds
                    .keys()
                    .map(move |&style| Variant { uma: u, style })
            })
            .map(|v| {
                (
                    v,
                    (0..c.maps.len())
                        .map(|m| {
                            Some(if v == f {
                                [5.0, -5.0, 0.0][m.min(2)]
                            } else {
                                v.uma as f64 * 0.01
                            })
                        })
                        .collect(),
                )
            })
            .collect();
        let d = warp::Drafter::new(&c, data(), &g);
        let pool: Vec<usize> = (0..c.roster.len())
            .filter(|&u| {
                c.roster[u].card_id != c.roster[f.uma].card_id
                    && c.roster[u].builds.keys().any(|&s| s != Style::Runaway)
            })
            .take(30)
            .collect();
        let shift = vec![[0.0; 5]; c.maps.len()];
        let bans = c.formats[0].ban_steps();
        for sc in warp::SCENARIOS {
            for (seed, side) in [(1, Side::First), (2, Side::Second), (3, Side::First)] {
                let m = d
                    .draft(f, sc, side, &pool, &shift, &bans, &mut Rng::new(seed))
                    .unwrap();
                assert_eq!((m.a.len(), m.b.len(), m.maps.len()), (5, 5, 7));
                assert_eq!(m.a.contains(&f), !(sc.banned || sc.vetoed), "{}", sc.name);
                let cards: std::collections::HashSet<i32> =
                    m.a.iter()
                        .chain(&m.b)
                        .map(|v| c.roster[v.uma].card_id)
                        .collect();
                assert_eq!(cards.len(), 10, "{}", sc.name);
            }
        }
    }

    #[test]
    fn other_runaways_can_answer_or_join_the_field_one_at_a_time() {
        let c = cfg();
        // Every Runaway beats everything else, so both sides want one.
        let g: warp::Gains = (0..c.roster.len())
            .flat_map(|u| c.roster[u].builds.keys().map(move |&s| (u, s)))
            .map(|(uma, style)| {
                let x = if style == Style::Runaway { 9.0 } else { 0.0 };
                (Variant { uma, style }, vec![Some(x); c.maps.len()])
            })
            .collect();
        let runs: Vec<usize> = (0..c.roster.len())
            .filter(|&u| c.roster[u].runaway_capable())
            .collect();
        let plain = |u: usize| Variant {
            uma: u,
            style: Style::Front,
        };
        let count = |t: &[Variant]| t.iter().filter(|v| v.style == Style::Runaway).count();
        let mut field = vec![plain(runs[0]), plain(runs[1])];
        warp::one_runaway(&g, 0, &mut field);
        assert_eq!(count(&field), 1);
        let f = Variant {
            uma: runs[0],
            style: Style::Runaway,
        };
        let pool: Vec<usize> = (0..c.roster.len())
            .filter(|&u| {
                c.roster[u].card_id != c.roster[f.uma].card_id
                    && c.roster[u].builds.keys().any(|&s| s != Style::Runaway)
            })
            .collect();
        let d = warp::Drafter::new(&c, data(), &g);
        let shift = vec![[0.0; 5]; c.maps.len()];
        let mut answers = 0;
        for seed in 0..6 {
            let m = d
                .draft(
                    f,
                    warp::SCENARIOS[0],
                    Side::Second,
                    &pool,
                    &shift,
                    &[],
                    &mut Rng::new(seed),
                )
                .unwrap();
            assert_eq!(count(&m.a), 1, "only the pick");
            assert!(count(&m.b) <= 1);
            answers += count(&m.b);
        }
        assert!(answers > 0);
    }
}
