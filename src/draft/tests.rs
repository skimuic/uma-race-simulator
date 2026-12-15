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
    let s = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/configs/draft5v5/smoke.json")).unwrap();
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
    let head: Vec<String> = lines.next().unwrap().split(',').map(str::to_string).collect();
    lines.map(|l| head.iter().cloned().zip(l.split(',').map(str::to_string)).collect()).collect()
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
    assert_eq!(load(SpotStruggleEntry::M5).param.CompeteTop.DistanceGap1, 5.0);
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
            let setup = run::build_race(&cfg, &cfg.courses[ci], Comp([3, 0, 1, 0, 1]), Comp([0, 1, 2, 1, 1]), key);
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
            assert!(res[..5].iter().all(|r| r.team == Team::A) && res[5..].iter().all(|r| r.team == Team::B));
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
    assert_eq!(run::run_race(data(), &cfg.rules, &s1), run::run_race(data(), &cfg.rules, &s2));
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
            let setup = run::build_race(&cfg, &cfg.courses[ci], Comp([5, 0, 0, 0, 0]), Comp([3, 2, 0, 0, 0]), key);
            let res = run::run_race(data(), &cfg.rules, &setup);
            for r in &res {
                assert!(r.spot_struggle_count <= 1, "{r:?}");
                if r.spot_struggle_count == 0 {
                    assert_eq!(r.spot_struggle_time, 0.0);
                }
            }
            any += res.iter().filter(|r| r.style == Style::Runaway && r.spot_struggle_count > 0).count();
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
            let setup = run::build_race(&cfg, &cfg.courses[ci], Comp([2, 0, 1, 1, 1]), Comp([2, 0, 1, 1, 1]), key);
            let a = run::run_race(data(), &cfg.rules, &setup);
            let b = run::run_race(&d5, &cfg.rules, &setup);
            let c = |res: &[run::RunnerResult]| res.iter().filter(|r| r.style == Style::Runaway && r.spot_struggle_count > 0).count();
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
    cfg.races = Some(RaceBlock { reps: 4 });
    cfg.compositions = CompSel::List(vec!["R1F0P2L1E1".into(), "R0F1P2L1E1".into(), "R2F0P1L1E1".into()]);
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
    for f in ["race_runners.csv", "race_summary.csv", "match_runners.csv", "matches.csv", "match_summary.csv"] {
        assert_eq!(std::fs::read(d1.join(f)).unwrap(), std::fs::read(d4.join(f)).unwrap(), "{f}");
    }
}

#[test]
fn ban_arm_has_no_runaways_and_open_arm_allows_five() {
    let mut cfg = smoke_config();
    cfg.compositions = CompSel::Keyword("all".into());
    cfg.opponents = CompSel::Keyword("all".into());
    let cells = experiment::cells(&cfg, false).unwrap();
    let open = cfg.arms.iter().position(|a| !a.runaway_ban).unwrap();
    let ban = cfg.arms.iter().position(|a| a.runaway_ban).unwrap();
    assert_eq!(cells.iter().filter(|c| c.arm == open).count(), 126 * 126);
    assert_eq!(cells.iter().filter(|c| c.arm == ban).count(), 56 * 56);
    assert!(cells.iter().filter(|c| c.arm == ban).all(|c| c.a.runaways() == 0 && c.b.runaways() == 0));
    assert!(cells.iter().any(|c| c.arm == open && c.a.runaways() == 5 && c.b.runaways() == 5));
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
        assert_eq!(pts, [4, 2, 1].get((place - 1) as usize).copied().unwrap_or(0));
        assert_eq!(r["engine_oonige"] == "1", r["style"] == "runaway");
        let k = (r["arm"].clone(), r["course"].clone(), r["comp_a"].clone(), r["comp_b"].clone(), r["rep"].clone());
        races.entry(k.clone()).or_default()[(r["team"] == "B") as usize] += pts;
        if place == 1 {
            first.insert(k, r["team"].clone());
        }
    }
    let summary = read_csv(&dir.join("race_summary.csv"));
    assert_eq!(summary.len(), experiment::cells(&cfg, true).unwrap().len());
    for s in &summary {
        let ks: Vec<_> = races.iter().filter(|(k, _)| k.0 == s["arm"] && k.1 == s["course"] && k.2 == s["comp_a"] && k.3 == s["comp_b"]).collect();
        assert_eq!(ks.len().to_string(), s["n"]);
        let mean_a = ks.iter().map(|(_, p)| p[0] as f64).sum::<f64>() / ks.len() as f64;
        assert!((mean_a - s["mean_points_a"].parse::<f64>().unwrap()).abs() < 1e-5);
        let fa = ks.iter().filter(|(k, _)| first[*k] == "A").count() as f64 / ks.len() as f64;
        assert!((fa - s["p_first_a"].parse::<f64>().unwrap()).abs() < 1e-5);
        assert!(ks.iter().all(|(_, p)| p[0] + p[1] == 7));
    }

    // Matches: replay the first-to-25 rule over each match's races in order.
    let mr = read_csv(&dir.join("match_runners.csv"));
    let mut per_match: BTreeMap<(String, String, String, u32), BTreeMap<u32, [i32; 2]>> = BTreeMap::new();
    for r in &mr {
        let k = (r["arm"].clone(), r["comp_a"].clone(), r["comp_b"].clone(), r["match"].parse().unwrap());
        per_match.entry(k).or_default().entry(r["race_no"].parse().unwrap()).or_default()[(r["team"] == "B") as usize] +=
            r["points"].parse::<i32>().unwrap();
    }
    let matches = read_csv(&dir.join("matches.csv"));
    assert_eq!(matches.len(), per_match.len());
    for m in &matches {
        let k = (m["arm"].clone(), m["comp_a"].clone(), m["comp_b"].clone(), m["match"].parse().unwrap());
        let rs = &per_match[&k];
        // Races numbered 1..=n with no gaps, and none after the decision.
        assert_eq!(rs.keys().copied().collect::<Vec<_>>(), (1..=rs.len() as u32).collect::<Vec<_>>());
        let o = play_match(&cfg.rules, |i| rs.get(&(i as u32 + 1)).copied().expect("match ran fewer races than the rule needs"));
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
