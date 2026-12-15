//! Running a whole config: cells, parallel workers, streamed CSV in a fixed order, summaries.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use crate::data::GameData;
use crate::draft::config::{Comp, Config, Counterfactual, Style};
use crate::draft::rules::{Team, play_match};
use crate::draft::run::{self, RunnerResult};

/// The header block every output file starts with (lines start with `# `).
#[derive(Clone, Debug, Default)]
pub struct Provenance {
    pub lines: Vec<(String, String)>,
}

impl Provenance {
    pub fn push(&mut self, k: &str, v: impl ToString) {
        self.lines.push((k.to_string(), v.to_string()));
    }
    pub fn header(&self) -> String {
        let mut s = String::from(
            "# draft5v5 harness output (uma-race-simulator). Lines starting with # are metadata.\n",
        );
        for (k, v) in &self.lines {
            let _ = writeln!(s, "# {k}={v}");
        }
        s
    }
}

/// FNV-1a 64, for content hashes in the header (not security).
pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Reps that share the (course, rep) race keys: races, counterfactuals and RNG interventions.
fn race_reps(cfg: &Config) -> u64 {
    let r = cfg.races.as_ref().map_or(0, |r| r.reps);
    let c = cfg.counterfactuals.as_ref().map_or(0, |c| c.reps);
    let i = cfg.rng_interventions.as_ref().map_or(0, |c| c.reps);
    r.max(c).max(i) as u64
}

/// Seed-index ranges of a run config (A6b S-29), from `seed_offset`: races (course rank x rep, shared on purpose by
/// every comp, counterfactual and RNG intervention of a course), matches (match x race, shared by every match cell),
/// stamina (course rank x rep). Course rank is the order of course_set_id, so config order does not matter.
pub fn seed_domains(cfg: &Config) -> Vec<(String, u64, u64)> {
    let nc = cfg.courses.len() as u64;
    let m = cfg
        .matches
        .as_ref()
        .map_or(0, |m| m.count as u64 * cfg.rules.max_races as u64);
    let st = cfg
        .stamina_solver
        .as_ref()
        .map_or(0, |s| s.reps as u64 * nc);
    run::seed_ranges(
        cfg.seed_offset,
        &[
            ("races", nc * race_reps(cfg)),
            ("matches", m),
            ("stamina", st),
        ],
    )
}

fn course_rank(cfg: &Config, ci: usize) -> u64 {
    let id = cfg.courses[ci].course_set_id;
    cfg.courses.iter().filter(|c| c.course_set_id < id).count() as u64
}

fn domain_start(cfg: &Config, name: &str) -> u64 {
    seed_domains(cfg)
        .into_iter()
        .find(|d| d.0 == name)
        .map(|d| d.1)
        .unwrap()
}

/// Key of race `rep` on course `ci` (races, counterfactuals, RNG interventions).
pub fn race_seed_key(cfg: &Config, ci: usize, rep: u32) -> u64 {
    run::alloc_key(
        cfg.base_seed,
        domain_start(cfg, "races") + course_rank(cfg, ci) * race_reps(cfg) + rep as u64,
    )
}

/// Key of race `k` of match `m` (match cells).
pub fn match_seed_key(cfg: &Config, m: u32, k: usize) -> u64 {
    run::alloc_key(
        cfg.base_seed,
        domain_start(cfg, "matches") + m as u64 * cfg.rules.max_races as u64 + k as u64,
    )
}

/// Key of stamina-solver race `rep` on course `ci`.
pub fn stamina_seed_key(cfg: &Config, ci: usize, rep: u32) -> u64 {
    let reps = cfg.stamina_solver.as_ref().map_or(0, |s| s.reps) as u64;
    run::alloc_key(
        cfg.base_seed,
        domain_start(cfg, "stamina") + course_rank(cfg, ci) * reps + rep as u64,
    )
}

/// Seed audit (A6b S-29) over the index ranges of one or more configs (stages): every range must fit below 2^31 and
/// no two ranges may overlap. Engine seeds are a bijection of the index, so disjoint ranges mean disjoint seeds.
/// Returns the report and the number of problems.
pub fn seed_audit(ranges: &[(String, u64, u64)]) -> (String, u64) {
    let mut report = String::from("domain,first_index,size\n");
    let mut bad = 0u64;
    for (d, s, n) in ranges {
        let _ = writeln!(report, "{d},{s},{n}");
        if s + n > 1 << 31 {
            bad += 1;
            let _ = writeln!(report, "  ERROR {d}: past 2^31");
        }
    }
    for (i, (d1, s1, n1)) in ranges.iter().enumerate() {
        for (d2, s2, n2) in &ranges[i + 1..] {
            if *n1 > 0 && *n2 > 0 && s1 < &(s2 + n2) && s2 < &(s1 + n1) {
                bad += 1;
                let _ = writeln!(
                    report,
                    "  ERROR {d1} and {d2} overlap; give one stage another seed_offset"
                );
            }
        }
    }
    let _ = writeln!(report, "problems,{bad}");
    (report, bad)
}

/// A unit of work, also one summary row: an (arm, comp A, comp B[, course]) cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub arm: usize,
    pub a: Comp,
    pub b: Comp,
    /// Race mode: the course index. Match mode: None.
    pub course: Option<usize>,
}

/// Every cell in output order: arm, comp A, comp B, then course (race mode).
pub fn cells(cfg: &Config, race_mode: bool) -> Result<Vec<Cell>, String> {
    let mut out = Vec::new();
    let ts = cfg.rules.team_size;
    for (ai, arm) in cfg.arms.iter().enumerate() {
        let max = arm.max_runaways(ts);
        let la = cfg.compositions.resolve(ts, max)?;
        let lb = cfg.opponents.resolve(ts, max)?;
        for &a in &la {
            for &b in &lb {
                if !arm.pair_ok(a, b) {
                    continue;
                }
                if race_mode {
                    for c in 0..cfg.courses.len() {
                        out.push(Cell {
                            arm: ai,
                            a,
                            b,
                            course: Some(c),
                        });
                    }
                } else {
                    out.push(Cell {
                        arm: ai,
                        a,
                        b,
                        course: None,
                    });
                }
            }
        }
    }
    Ok(out)
}

pub const RUNNER_COLUMNS: &str = "team,slot,style,engine_oonige,gate,place,points,finish_time,hp_at_goal,max_hp,hp_empty,last_spurt_result,full_spurt,spot_struggle_count,spot_struggle_time,rushed_time,start_delay";

pub fn runner_fields(r: &RunnerResult) -> String {
    format!(
        "{},{},{},{},{},{},{},{:.4},{:.3},{:.3},{},{},{},{},{:.4},{:.4},{:.4}",
        r.team.label(),
        r.slot,
        r.style.name(),
        r.engine_oonige as u8,
        r.gate,
        r.place,
        r.points,
        r.finish_time,
        r.hp_at_goal,
        r.max_hp,
        r.hp_empty as u8,
        r.last_spurt_result,
        r.full_spurt() as u8,
        r.spot_struggle_count,
        r.spot_struggle_time,
        r.rushed_time,
        r.start_delay
    )
}

/// Running mean / variance (Welford).
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Moments {
    pub n: u64,
    mean: f64,
    m2: f64,
}

impl Moments {
    pub fn add(&mut self, x: f64) {
        self.n += 1;
        let d = x - self.mean;
        self.mean += d / self.n as f64;
        self.m2 += d * (x - self.mean);
    }
    pub fn mean(&self) -> f64 {
        if self.n == 0 { f64::NAN } else { self.mean }
    }
    /// Sample SD (n-1).
    pub fn sd(&self) -> f64 {
        if self.n < 2 {
            f64::NAN
        } else {
            (self.m2 / (self.n - 1) as f64).sqrt()
        }
    }
}

/// What one cell produced: raw rows and its summary row.
struct CellOut {
    rows: String,
    events: String,
    extra: String,
    summary: String,
    races: u64,
}

pub const RACE_RUNNERS_HEADER: &str = "arm,course,course_set_id,comp_a,comp_b,rep,race_key,seed";
pub const RACE_SUMMARY_HEADER: &str = "arm,course,comp_a,comp_b,n,mean_points_a,sd_points_a,mean_points_b,sd_points_b,mean_diff,sd_diff,p_first_a,p_runaway_first,spot_struggle_races";
pub const MATCH_RUNNERS_HEADER: &str =
    "arm,comp_a,comp_b,match,race_no,course,course_set_id,race_key,seed";
pub const MATCHES_HEADER: &str =
    "arm,comp_a,comp_b,match,races_played,points_a,points_b,winner,reached_target";
pub const MATCH_SUMMARY_HEADER: &str =
    "arm,comp_a,comp_b,n,p_a_wins,p_b_wins,p_draw,mean_races,mean_points_a,mean_points_b";

pub const RACE_EVENTS_HEADER: &str =
    "arm,course,comp_a,comp_b,rep,race_key,team,slot,style,kind,skill_id,start,end";

fn run_race_cell(
    cfg: &Config,
    data: &GameData,
    cell: &Cell,
    reps: u32,
    want_events: bool,
) -> CellOut {
    let ci = cell.course.unwrap();
    let course = &cfg.courses[ci];
    let arm = &cfg.arms[cell.arm].name;
    let (mut pa, mut pb, mut diff) = (Moments::default(), Moments::default(), Moments::default());
    let (mut first_a, mut runaway_first, mut spot_races) = (0u64, 0u64, 0u64);
    let mut rows = String::new();
    let mut events = String::new();
    for rep in 0..reps {
        let key = race_seed_key(cfg, ci, rep);
        let setup = run::build_race(cfg, course, cell.a, cell.b, key);
        let (res, ev) = run::run_race_full(data, &cfg.rules, &setup, want_events);
        for e in &ev {
            let _ = writeln!(
                events,
                "{arm},{},{},{},{rep},{key},{},{},{},{},{},{:.4},{}",
                course.name,
                cell.a,
                cell.b,
                setup.team_of_slot[e.slot].label(),
                e.slot,
                setup.style_of_slot[e.slot].name(),
                e.kind,
                e.skill_id,
                e.start,
                e.end.map_or("NA".into(), |t| format!("{t:.4}"))
            );
        }
        let p = run::team_points(&res);
        pa.add(p[0] as f64);
        pb.add(p[1] as f64);
        diff.add((p[0] - p[1]) as f64);
        let winner = res.iter().find(|r| r.place == 1).unwrap();
        first_a += (winner.team == Team::A) as u64;
        runaway_first += (winner.style == Style::Runaway) as u64;
        spot_races += res.iter().any(|r| r.spot_struggle_count > 0) as u64;
        for r in &res {
            let _ = writeln!(
                rows,
                "{arm},{},{},{},{},{rep},{key},{},{}",
                course.name,
                course.course_set_id,
                cell.a,
                cell.b,
                setup.input.random_seed,
                runner_fields(r)
            );
        }
    }
    let n = reps as f64;
    let summary = format!(
        "{arm},{},{},{},{},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6},{}\n",
        course.name,
        cell.a,
        cell.b,
        reps,
        pa.mean(),
        pa.sd(),
        pb.mean(),
        pb.sd(),
        diff.mean(),
        diff.sd(),
        first_a as f64 / n,
        runaway_first as f64 / n,
        spot_races
    );
    CellOut {
        rows,
        events,
        extra: String::new(),
        summary,
        races: reps as u64,
    }
}

pub const COUNTERFACTUAL_HEADER: &str =
    "arm,course,course_set_id,comp_a,comp_b,rep,kind,target_slot,race_key,seed";
pub const MATCH_RNG_RUNNERS_HEADER: &str =
    "arm,comp_a,comp_b,match,variant,race,course,course_set_id,race_key,seed";
pub const MATCH_RNG_MATCHES_HEADER: &str = "arm,comp_a,comp_b,match,variant,races_played,points_a,points_b,winner,reached_target,race_keys";
pub const RNG_DRAWS_HEADER: &str = "arm,course_set_id,comp_a,comp_b,rep,variant,stream,draw_index,phase,frame,recipient_slot,recipient_style,intervened";
pub const RNG_INTERVENTION_HEADER: &str =
    "arm,course,course_set_id,comp_a,comp_b,rep,variant,race_key,seed";

/// Open-arm race cells whose comps hold at least one Runaway.
fn runaway_cells(cfg: &Config) -> Result<Vec<Cell>, String> {
    Ok(cells(cfg, true)?
        .into_iter()
        .filter(|c| {
            !cfg.arms[c.arm].runaway_ban
                && (c.a.0[Style::Runaway as usize] + c.b.0[Style::Runaway as usize]) > 0
        })
        .collect())
}

/// P1 counterfactuals (A5-03): each seed once per kind, same key. Seeds share `TAG_RACE` keys with `races`, so `base`
/// rows equal the `races` rows of the same cell and rep.
fn run_counterfactual_cell(
    cfg: &Config,
    data: &GameData,
    cell: &Cell,
    reps: u32,
    kinds: &[Counterfactual],
) -> CellOut {
    let ci = cell.course.unwrap();
    let course = &cfg.courses[ci];
    let arm = &cfg.arms[cell.arm].name;
    let mut rows = String::new();
    let mut races = 0;
    for rep in 0..reps {
        let key = race_seed_key(cfg, ci, rep);
        for &kind in kinds {
            let base = run::build_race(cfg, course, cell.a, cell.b, key);
            // Single-slot kinds: one race per Runaway slot (slot order); others: one race, target "all"/"none".
            let targets: Vec<Option<usize>> = if kind.single_slot() {
                (0..base.style_of_slot.len())
                    .filter(|&s| base.style_of_slot[s] == Style::Runaway)
                    .map(Some)
                    .collect()
            } else {
                vec![None]
            };
            let kname = serde_json::to_value(kind).unwrap();
            for t in targets {
                let setup = run::build_counterfactual(cfg, course, cell.a, cell.b, key, kind, t);
                let res = run::run_race(data, &cfg.rules, &setup);
                races += 1;
                let tname = match (t, kind) {
                    (Some(t), _) => t.to_string(),
                    (None, Counterfactual::Base) => "none".into(),
                    (None, _) => "all".into(),
                };
                for r in &res {
                    let _ = writeln!(
                        rows,
                        "{arm},{},{},{},{},{rep},{},{tname},{key},{},{}",
                        course.name,
                        course.course_set_id,
                        cell.a,
                        cell.b,
                        kname.as_str().unwrap(),
                        setup.input.random_seed,
                        runner_fields(r)
                    );
                }
            }
        }
    }
    CellOut {
        rows,
        events: String::new(),
        extra: String::new(),
        summary: String::new(),
        races,
    }
}

/// P2 controlled RNG interventions (A5-02): per-horse RNG; variant 0 as is, variant j re-salts only the Runaway horses.
fn run_rng_intervention_cell(
    cfg: &Config,
    data: &GameData,
    cell: &Cell,
    reps: u32,
    variants: u32,
    draw_log: bool,
) -> CellOut {
    let ci = cell.course.unwrap();
    let course = &cfg.courses[ci];
    let arm = &cfg.arms[cell.arm].name;
    let mut events = String::new();
    let mut rows = String::new();
    let mut races = 0;
    for rep in 0..reps {
        let key = race_seed_key(cfg, ci, rep);
        let base = run::build_race_with(
            &cfg.builds,
            cfg.race_type,
            course,
            cell.a,
            cell.b,
            key,
            |_, _| None,
        )
        .per_horse_rng();
        for v in 0..=variants {
            let mut setup = base.clone();
            let salts = setup.rng_salts.as_mut().unwrap();
            for slot in 0..setup.style_of_slot.len() {
                if setup.style_of_slot[slot] == Style::Runaway {
                    salts[setup.gate_of_slot[slot]] = v as u64;
                }
            }
            let res = if draw_log {
                let (res, log) = run::run_race_logged(data, &cfg.rules, &setup);
                let mut slot_of_gate = vec![0; setup.gate_of_slot.len()];
                for (slot, &g) in setup.gate_of_slot.iter().enumerate() {
                    slot_of_gate[g] = slot;
                }
                for d in &log {
                    let (slot, style, hit) = match d.recipient {
                        Some(g) => {
                            let sl = slot_of_gate[g];
                            let st = setup.style_of_slot[sl];
                            // Intervened: a Runaway's own stream, re-salted in variants > 0.
                            let hit = v > 0 && st == Style::Runaway && d.stream == Some(g);
                            (sl.to_string(), st.name(), hit)
                        }
                        None => ("none".into(), "none", false),
                    };
                    let stream = d.stream.map_or("shared".to_string(), |g| {
                        format!("horse{}", slot_of_gate[g])
                    });
                    let _ = writeln!(
                        events,
                        "{arm},{},{},{},{rep},{v},{stream},{},{},{},{slot},{style},{}",
                        course.course_set_id, cell.a, cell.b, d.index, d.phase, d.frame, hit as u8
                    );
                }
                res
            } else {
                run::run_race(data, &cfg.rules, &setup)
            };
            races += 1;
            for r in &res {
                let _ = writeln!(
                    rows,
                    "{arm},{},{},{},{},{rep},{v},{key},{},{}",
                    course.name,
                    course.course_set_id,
                    cell.a,
                    cell.b,
                    setup.input.random_seed,
                    runner_fields(r)
                );
            }
        }
    }
    CellOut {
        rows,
        events,
        extra: String::new(),
        summary: String::new(),
        races,
    }
}

/// Open-arm match cells with at least one Runaway.
fn runaway_match_cells(cfg: &Config) -> Result<Vec<Cell>, String> {
    Ok(cells(cfg, false)?
        .into_iter()
        .filter(|c| {
            !cfg.arms[c.arm].runaway_ban
                && (c.a.0[Style::Runaway as usize] + c.b.0[Style::Runaway as usize]) > 0
        })
        .collect())
}

/// Match-level P2 (A6b S-11): every variant replays the same pre-generated race keys and stops on its own.
fn run_match_rng_cell(
    cfg: &Config,
    data: &GameData,
    cell: &Cell,
    matches: u32,
    variants: u32,
    order: &[usize],
) -> CellOut {
    let arm = &cfg.arms[cell.arm].name;
    let (mut rows, mut extra, mut races) = (String::new(), String::new(), 0u64);
    for m in 0..matches {
        let keys: Vec<u64> = (0..cfg.rules.max_races)
            .map(|k| match_seed_key(cfg, m, k))
            .collect();
        let key_list = keys
            .iter()
            .map(|k| k.to_string())
            .collect::<Vec<_>>()
            .join(";");
        for v in 0..=variants {
            let o = play_match(&cfg.rules, |k| {
                let course = &cfg.courses[order[k]];
                let mut setup =
                    run::build_race(cfg, course, cell.a, cell.b, keys[k]).per_horse_rng();
                let salts = setup.rng_salts.as_mut().unwrap();
                for slot in 0..setup.style_of_slot.len() {
                    if setup.style_of_slot[slot] == Style::Runaway {
                        salts[setup.gate_of_slot[slot]] = v as u64;
                    }
                }
                let res = run::run_race(data, &cfg.rules, &setup);
                for r in &res {
                    let _ = writeln!(
                        rows,
                        "{arm},{},{},{m},{v},{},{},{},{},{},{}",
                        cell.a,
                        cell.b,
                        k + 1,
                        course.name,
                        course.course_set_id,
                        keys[k],
                        setup.input.random_seed,
                        runner_fields(r)
                    );
                }
                run::team_points(&res)
            });
            races += o.races_played as u64;
            let w = o.winner.map_or("draw", |t| t.label());
            let _ = writeln!(
                extra,
                "{arm},{},{},{m},{v},{},{},{},{w},{},{key_list}",
                cell.a, cell.b, o.races_played, o.points[0], o.points[1], o.reached_target as u8
            );
        }
    }
    CellOut {
        rows,
        events: String::new(),
        extra,
        summary: String::new(),
        races,
    }
}

fn run_match_cell(
    cfg: &Config,
    data: &GameData,
    cell: &Cell,
    count: u32,
    order: &[usize],
) -> CellOut {
    let arm = &cfg.arms[cell.arm].name;
    let (mut rows, mut extra) = (String::new(), String::new());
    let (mut wa, mut wb, mut draw, mut races) = (0u64, 0u64, 0u64, 0u64);
    let (mut ra, mut pa, mut pb) = (Moments::default(), Moments::default(), Moments::default());
    for m in 0..count {
        let o = play_match(&cfg.rules, |k| {
            let ci = order[k];
            let course = &cfg.courses[ci];
            let key = match_seed_key(cfg, m, k);
            let setup = run::build_race(cfg, course, cell.a, cell.b, key);
            let res = run::run_race(data, &cfg.rules, &setup);
            for r in &res {
                let _ = writeln!(
                    rows,
                    "{arm},{},{},{m},{},{},{},{key},{},{}",
                    cell.a,
                    cell.b,
                    k + 1,
                    course.name,
                    course.course_set_id,
                    setup.input.random_seed,
                    runner_fields(r)
                );
            }
            run::team_points(&res)
        });
        races += o.races_played as u64;
        let w = match o.winner {
            Some(Team::A) => {
                wa += 1;
                "A"
            }
            Some(Team::B) => {
                wb += 1;
                "B"
            }
            None => {
                draw += 1;
                "draw"
            }
        };
        ra.add(o.races_played as f64);
        pa.add(o.points[0] as f64);
        pb.add(o.points[1] as f64);
        let _ = writeln!(
            extra,
            "{arm},{},{},{m},{},{},{},{w},{}",
            cell.a, cell.b, o.races_played, o.points[0], o.points[1], o.reached_target as u8
        );
    }
    let n = count as f64;
    let summary = format!(
        "{arm},{},{},{count},{:.6},{:.6},{:.6},{:.6},{:.6},{:.6}\n",
        cell.a,
        cell.b,
        wa as f64 / n,
        wb as f64 / n,
        draw as f64 / n,
        ra.mean(),
        pa.mean(),
        pb.mean()
    );
    CellOut {
        rows,
        events: String::new(),
        extra,
        summary,
        races,
    }
}

/// Runs `work(i)` for i in 0..n on `threads` threads and hands results to `sink` in index order (deterministic
/// output for any thread count).
pub(crate) fn ordered_parallel<T: Send>(
    n: usize,
    threads: usize,
    work: impl Fn(usize) -> T + Sync,
    mut sink: impl FnMut(T) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let next = AtomicUsize::new(0);
    let (tx, rx) = mpsc::sync_channel::<(usize, T)>(threads.max(1) * 4);
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            let tx = tx.clone();
            let (next, work) = (&next, &work);
            s.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= n {
                        break;
                    }
                    if tx.send((i, work(i))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut pending = BTreeMap::new();
        let mut want = 0;
        for (i, t) in rx {
            pending.insert(i, t);
            while let Some(t) = pending.remove(&want) {
                sink(t)?;
                want += 1;
            }
        }
        Ok(())
    })
}

fn create(
    dir: &Path,
    name: &str,
    prov: &Provenance,
    columns: &str,
) -> std::io::Result<std::io::BufWriter<std::fs::File>> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(dir.join(name))?);
    f.write_all(prov.header().as_bytes())?;
    writeln!(f, "{columns}")?;
    Ok(f)
}

/// Counts of what a run will simulate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub race_cells: usize,
    pub race_races: u64,
    pub match_cells: usize,
    /// Upper bound (every match goes to `max_races`).
    pub match_races_max: u64,
    pub counterfactual_races: u64,
    pub rng_intervention_races: u64,
    /// Stamina solver upper bound (not part of `run`).
    pub stamina_races_max: u64,
}

impl Plan {
    pub fn total_max(&self) -> u64 {
        self.race_races
            + self.match_races_max
            + self.counterfactual_races
            + self.rng_intervention_races
    }
}

pub fn plan(cfg: &Config) -> Result<Plan, String> {
    let mut p = Plan::default();
    if let Some(r) = &cfg.races {
        p.race_cells = cells(cfg, true)?.len();
        p.race_races = p.race_cells as u64 * r.reps as u64;
    }
    if let Some(m) = &cfg.matches {
        p.match_cells = cells(cfg, false)?.len();
        p.match_races_max = p.match_cells as u64 * m.count as u64 * cfg.rules.max_races as u64;
    }
    if let Some(c) = &cfg.counterfactuals {
        let per_seed = |cell: &Cell| -> u64 {
            let r = (cell.a.0[Style::Runaway as usize] + cell.b.0[Style::Runaway as usize]) as u64;
            c.kinds
                .iter()
                .map(|k| if k.single_slot() { r } else { 1 })
                .sum()
        };
        p.counterfactual_races =
            runaway_cells(cfg)?.iter().map(per_seed).sum::<u64>() * c.reps as u64;
    }
    if let Some(r) = &cfg.rng_interventions {
        p.rng_intervention_races =
            runaway_cells(cfg)?.len() as u64 * r.reps as u64 * (r.variants as u64 + 1);
    }
    if let Some(r) = &cfg.match_rng_interventions {
        p.rng_intervention_races += runaway_match_cells(cfg)?.len() as u64
            * r.matches as u64
            * (r.variants as u64 + 1)
            * cfg.rules.max_races as u64;
    }
    if let Some(sv) = &cfg.stamina_solver {
        let candidates = ((sv.max - sv.min) / sv.step.max(1) + 1).max(0) as u64;
        p.stamina_races_max = cfg.courses.len() as u64 * 5 * candidates * sv.reps as u64;
    }
    Ok(p)
}

/// Runs the race and match blocks of `cfg` into `out`. Returns races simulated.
pub fn run(
    cfg: &Config,
    data: &GameData,
    prov: &Provenance,
    out: &Path,
    threads: usize,
) -> std::io::Result<u64> {
    run_part(cfg, data, prov, out, threads, None)
}

/// Chunk `k` of `n` of a list of `len` cells: a contiguous range, so the chunks in order concatenate to the whole.
pub fn chunk_range(len: usize, part: Option<(usize, usize)>) -> std::ops::Range<usize> {
    match part {
        None => 0..len,
        Some((k, n)) => len * k / n..len * (k + 1) / n,
    }
}

fn slice<T: Clone>(v: Vec<T>, part: Option<(usize, usize)>) -> Vec<T> {
    let r = chunk_range(v.len(), part);
    v[r].to_vec()
}

/// Like `run`, for chunk `part = (k, n)` of every block's cells (None: all). Every cell is seeded by its own key, so
/// the chunks' rows, concatenated in chunk order, equal an unchunked run's rows byte for byte.
pub fn run_part(
    cfg: &Config,
    data: &GameData,
    prov: &Provenance,
    out: &Path,
    threads: usize,
    part: Option<(usize, usize)>,
) -> std::io::Result<u64> {
    std::fs::create_dir_all(out)?;
    let mut total = 0;
    if let Some(rb) = &cfg.races {
        let cs = slice(cells(cfg, true).map_err(std::io::Error::other)?, part);
        let mut raw = create(
            out,
            "race_runners.csv",
            prov,
            &format!("{RACE_RUNNERS_HEADER},{RUNNER_COLUMNS}"),
        )?;
        let mut sum = create(out, "race_summary.csv", prov, RACE_SUMMARY_HEADER)?;
        let mut evf = if rb.events {
            Some(create(out, "race_events.csv", prov, RACE_EVENTS_HEADER)?)
        } else {
            None
        };
        ordered_parallel(
            cs.len(),
            threads,
            |i| run_race_cell(cfg, data, &cs[i], rb.reps, rb.events),
            |o| {
                total += o.races;
                raw.write_all(o.rows.as_bytes())?;
                if let Some(f) = evf.as_mut() {
                    f.write_all(o.events.as_bytes())?;
                }
                sum.write_all(o.summary.as_bytes())
            },
        )?;
        raw.flush()?;
        sum.flush()?;
        if let Some(f) = evf.as_mut() {
            f.flush()?;
        }
    }
    if let Some(mb) = &cfg.matches {
        let cs = slice(cells(cfg, false).map_err(std::io::Error::other)?, part);
        let order: Vec<usize> = mb
            .course_order
            .iter()
            .map(|n| cfg.course(n).unwrap().0)
            .collect();
        let mut raw = create(
            out,
            "match_runners.csv",
            prov,
            &format!("{MATCH_RUNNERS_HEADER},{RUNNER_COLUMNS}"),
        )?;
        let mut ms = create(out, "matches.csv", prov, MATCHES_HEADER)?;
        let mut sum = create(out, "match_summary.csv", prov, MATCH_SUMMARY_HEADER)?;
        ordered_parallel(
            cs.len(),
            threads,
            |i| run_match_cell(cfg, data, &cs[i], mb.count, &order),
            |o| {
                total += o.races;
                raw.write_all(o.rows.as_bytes())?;
                ms.write_all(o.extra.as_bytes())?;
                sum.write_all(o.summary.as_bytes())
            },
        )?;
        raw.flush()?;
        ms.flush()?;
        sum.flush()?;
    }
    if let Some(cf) = &cfg.counterfactuals {
        let cs = slice(runaway_cells(cfg).map_err(std::io::Error::other)?, part);
        let mut raw = create(
            out,
            "counterfactual_runners.csv",
            prov,
            &format!("{COUNTERFACTUAL_HEADER},{RUNNER_COLUMNS}"),
        )?;
        ordered_parallel(
            cs.len(),
            threads,
            |i| run_counterfactual_cell(cfg, data, &cs[i], cf.reps, &cf.kinds),
            |o| {
                total += o.races;
                raw.write_all(o.rows.as_bytes())
            },
        )?;
        raw.flush()?;
    }
    if let Some(ri) = &cfg.rng_interventions {
        let cs = slice(runaway_cells(cfg).map_err(std::io::Error::other)?, part);
        let mut raw = create(
            out,
            "rng_intervention_runners.csv",
            prov,
            &format!("{RNG_INTERVENTION_HEADER},{RUNNER_COLUMNS}"),
        )?;
        let mut draws = if ri.draw_log {
            Some(create(out, "rng_draws.csv", prov, RNG_DRAWS_HEADER)?)
        } else {
            None
        };
        ordered_parallel(
            cs.len(),
            threads,
            |i| run_rng_intervention_cell(cfg, data, &cs[i], ri.reps, ri.variants, ri.draw_log),
            |o| {
                total += o.races;
                if let Some(f) = draws.as_mut() {
                    f.write_all(o.events.as_bytes())?;
                }
                raw.write_all(o.rows.as_bytes())
            },
        )?;
        raw.flush()?;
        if let Some(f) = draws.as_mut() {
            f.flush()?;
        }
    }
    if let Some(mi) = &cfg.match_rng_interventions {
        let cs = slice(
            runaway_match_cells(cfg).map_err(std::io::Error::other)?,
            part,
        );
        let order: Vec<usize> = cfg
            .matches
            .as_ref()
            .unwrap()
            .course_order
            .iter()
            .map(|n| cfg.course(n).unwrap().0)
            .collect();
        let mut raw = create(
            out,
            "match_rng_runners.csv",
            prov,
            &format!("{MATCH_RNG_RUNNERS_HEADER},{RUNNER_COLUMNS}"),
        )?;
        let mut ms = create(out, "match_rng_matches.csv", prov, MATCH_RNG_MATCHES_HEADER)?;
        ordered_parallel(
            cs.len(),
            threads,
            |i| run_match_rng_cell(cfg, data, &cs[i], mi.matches, mi.variants, &order),
            |o| {
                total += o.races;
                raw.write_all(o.rows.as_bytes())?;
                ms.write_all(o.extra.as_bytes())
            },
        )?;
        raw.flush()?;
        ms.flush()?;
    }
    Ok(total)
}

/// Header written to `<out>/run_header.txt` when a chunked run starts; a resume must produce the same one.
pub const RUN_HEADER_FILE: &str = "run_header.txt";

/// Runs `cfg` in `n` chunks under `out/chunks/NNNN`, skipping chunks already done (a chunk is done once its
/// directory exists: it is written to `NNNN.tmp` and renamed at the end, so an interrupted chunk is redone from
/// scratch). The run header (provenance plus chunk count) must match the one saved at the first start, so a resume
/// can't mix binaries, data or configs. `only = (a, b)` runs chunks a..b alone (to split a run over machines: copy
/// the finished `chunks/NNNN` folders together, then `--resume` merges). Merges once every chunk is done. `progress(k, n, races, secs)` is called
/// after each chunk run now. Returns races simulated in this call.
pub fn run_chunked(
    cfg: &Config,
    data: &GameData,
    prov: &Provenance,
    out: &Path,
    threads: usize,
    n: usize,
    only: Option<(usize, usize)>,
    mut progress: impl FnMut(usize, usize, u64, f64),
) -> std::io::Result<u64> {
    if n == 0 {
        return Err(std::io::Error::other("chunks must be >= 1"));
    }
    let header = format!("{}# chunks={n}\n", prov.header());
    std::fs::create_dir_all(out.join("chunks"))?;
    let hp = out.join(RUN_HEADER_FILE);
    match std::fs::read_to_string(&hp) {
        Ok(old) if old != header => {
            return Err(std::io::Error::other(format!(
                "{} differs from this run (binary, data, config or chunk count changed); use a new --out",
                hp.display()
            )));
        }
        Ok(_) => {}
        Err(_) => std::fs::write(&hp, &header)?,
    }
    let mut total = 0;
    for k in 0..n {
        if only.is_some_and(|(a, b)| k < a || k >= b) {
            continue;
        }
        let done = out.join("chunks").join(format!("{k:04}"));
        if done.is_dir() {
            continue;
        }
        let tmp = out.join("chunks").join(format!("{k:04}.tmp"));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp)?;
        }
        let t = std::time::Instant::now();
        let races = run_part(cfg, data, prov, &tmp, threads, Some((k, n)))?;
        crate::draft::run::rename_retry(&tmp, &done)?;
        total += races;
        progress(k, n, races, t.elapsed().as_secs_f64());
    }
    if missing_chunks(&out.join("chunks"), n) == 0 {
        merge_chunks(out, n)?;
    }
    Ok(total)
}

/// How many of chunks 0..n are not finished in `dir` (a run split over machines merges once this is 0).
pub fn missing_chunks(dir: &Path, n: usize) -> usize {
    (0..n)
        .filter(|k| !dir.join(format!("{k:04}")).is_dir())
        .count()
}

/// Concatenates `out/chunks/0000..` into `out`: each CSV keeps chunk 0's metadata and column lines, then every chunk's
/// data rows in chunk order.
pub fn merge_chunks(out: &Path, n: usize) -> std::io::Result<()> {
    let dir = |k: usize| out.join("chunks").join(format!("{k:04}"));
    let mut names: Vec<String> = std::fs::read_dir(dir(0))?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|f| f.ends_with(".csv"))
        .collect();
    names.sort();
    for name in names {
        let mut f = std::io::BufWriter::new(std::fs::File::create(out.join(&name))?);
        for k in 0..n {
            let text = std::fs::read_to_string(dir(k).join(&name))?;
            let mut seen_columns = false;
            for line in text.split_inclusive('\n') {
                let meta = !seen_columns && line.starts_with('#');
                let columns = !seen_columns && !meta;
                if columns {
                    seen_columns = true;
                }
                if k == 0 || !(meta || columns) {
                    f.write_all(line.as_bytes())?;
                }
            }
        }
        f.flush()?;
    }
    Ok(())
}

/// One stamina-solver result.
#[derive(Clone, Debug, PartialEq)]
pub struct StaminaRow {
    pub course: String,
    pub style: Style,
    /// None = no candidate up to `max` met the target.
    pub stamina: Option<i32>,
    pub share: f64,
    pub n: u64,
}

/// For each course and style: the lowest stamina on the grid `min, min+step, ..., max` at which at least
/// `target_share` of that style's runners reach full spurt without running out of HP, in the solver field (both teams
/// play `field`; a style missing from it takes team A's slot 0; every runner of the tested style gets the candidate
/// stamina, every other runner `others_stamina`). Races are seeded per (course, rep), the same for every candidate.
pub fn solve_stamina(
    cfg: &Config,
    data: &GameData,
    threads: usize,
) -> Result<Vec<StaminaRow>, String> {
    let sv = cfg
        .stamina_solver
        .as_ref()
        .ok_or("no stamina_solver block")?;
    let field = Comp::parse(&sv.field)?;
    if field.size() != cfg.rules.team_size || sv.step <= 0 || sv.min > sv.max {
        return Err("stamina_solver: bad field size or grid".into());
    }
    let jobs: Vec<(usize, Style)> = (0..cfg.courses.len())
        .flat_map(|c| Style::ALL.map(|s| (c, s)))
        .collect();
    let mut out = Vec::new();
    ordered_parallel(
        jobs.len(),
        threads,
        |j| {
            let (ci, style) = jobs[j];
            let course = &cfg.courses[ci];
            let mut a = field;
            if a.0[style as usize] == 0 {
                let first = a.slots()[0];
                a.0[first as usize] -= 1;
                a.0[style as usize] += 1;
            }
            let mut last = (0.0, 0);
            let mut s = sv.min;
            while s <= sv.max {
                let (mut ok, mut n) = (0u64, 0u64);
                for rep in 0..sv.reps {
                    let key = stamina_seed_key(cfg, ci, rep);
                    let setup = run::build_race_with(
                        &cfg.builds,
                        cfg.race_type,
                        course,
                        a,
                        field,
                        key,
                        |_, st| Some(if st == style { s } else { sv.others_stamina }),
                    );
                    for r in run::run_race(data, &cfg.rules, &setup)
                        .iter()
                        .filter(|r| r.style == style)
                    {
                        n += 1;
                        ok += (r.full_spurt() && !r.hp_empty) as u64;
                    }
                }
                let share = ok as f64 / n as f64;
                last = (share, n);
                if share >= sv.target_share {
                    return StaminaRow {
                        course: course.name.clone(),
                        style,
                        stamina: Some(s),
                        share,
                        n,
                    };
                }
                s += sv.step;
            }
            StaminaRow {
                course: course.name.clone(),
                style,
                stamina: None,
                share: last.0,
                n: last.1,
            }
        },
        |r| {
            out.push(r);
            Ok(())
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(out)
}
