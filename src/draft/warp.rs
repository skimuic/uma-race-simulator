//! Next-version tools that ask how much a pick shapes the game, not only how strong it is (docs/next-version.md):
//! `lineups` compares team line-ups by their Fronts and Runaways, `warp` puts every top pick of every style into the
//! same seat of the same race, and `matches` drafts whole matches for a pick, against it and without it. Runaways get
//! no test of their own: every measure is computed for every pick.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::api::HorseInput;
use crate::data::GameData;
use crate::draft::config::{CourseSpec, Style};
use crate::draft::draftsim::{
    self, Action, DraftConfig, MatchBuild, Rng, Side, Variant, map_class,
};
use crate::draft::experiment::{Moments, ordered_parallel};
use crate::draft::next::{
    Fields, TAG_CAND, TAG_FIELD, listed, race, start_of, with_conditions, write_atomic,
};
use crate::draft::rules::{Team, play_match};
use crate::draft::run::{self, RunnerResult, splitmix64};

/// Runners of one team by style: Runaways, Fronts, Paces, and backliners (Late or End, as drafted).
pub type Team4 = [usize; 4];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lineup {
    pub a: Team4,
    pub b: Team4,
    /// The line-up (index into `types`) this one is compared with on the same races.
    pub vs: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LineupSpec {
    pub types: Vec<Lineup>,
    /// Races per course and line-up.
    pub races: u32,
}

/// Which picks the `warp` and `matches` tools look at: for every style, the best `by_mean` over the whole map pool and
/// the best `by_peak` on their own best courses (`peak_share` of the course weight), from the `score` files.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WarpSpec {
    pub by_mean: usize,
    pub by_peak: usize,
    pub peak_share: f64,
    /// Races per course.
    pub races: u32,
}

impl WarpSpec {
    pub fn most_picks(&self) -> usize {
        Style::ALL.len() * (self.by_mean + self.by_peak)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchSpec {
    /// Matches per pick; every scenario and every pick replays the same ones.
    pub matches: u32,
    /// Outfits both teams draft from, drawn by how often players draft them.
    pub pool: usize,
}

impl LineupSpec {
    pub fn validate(&self, cfg: &DraftConfig) -> Result<(), String> {
        let e = |m: &str| Err(format!("next.lineups: {m}"));
        if self.types.is_empty() || self.races < 2 {
            return e("needs line-ups and races >= 2");
        }
        let cap = cfg.roster.iter().filter(|u| u.runaway_capable()).count();
        for t in &self.types {
            if [t.a, t.b].iter().any(|x| x.iter().sum::<usize>() != 5) {
                return e("every team needs 5 runners");
            }
            if t.a[0] + t.b[0] > cap {
                return e("more Runaways than Runaway outfits");
            }
            if t.vs >= self.types.len() {
                return e("vs points past the list");
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------------------- measures

/// What is measured on every runner.
const MEASURES: [&str; 7] = [
    "points",
    "win",
    "pace_up_m",
    "pace_up_ex_m",
    "at_mark_m",
    "behind_leader_m",
    "out_of_stamina",
];
const NM: usize = MEASURES.len();

fn measure(r: &RunnerResult) -> [f64; NM] {
    [
        r.points as f64,
        (r.place == 1) as u8 as f64,
        r.pacing.pace_up_m as f64,
        r.pacing.pace_up_ex_m as f64,
        r.pacing.at_mark as f64,
        r.pacing.behind_leader as f64,
        r.hp_empty as u8 as f64,
    ]
}

/// Totals of one race over a group of runners.
#[derive(Clone, Copy, Debug, Default)]
struct Sum {
    n: u32,
    x: [f64; NM],
}

impl Sum {
    fn plus(&self, o: &Sum) -> Sum {
        let mut s = *self;
        s.n += o.n;
        for (a, b) in s.x.iter_mut().zip(o.x) {
            *a += b;
        }
        s
    }

    fn add(&mut self, r: &RunnerResult) {
        self.n += 1;
        for (a, b) in self.x.iter_mut().zip(measure(r)) {
            *a += b;
        }
    }
}

/// Per-runner means over races, and the change against another race with the same seed.
#[derive(Clone, Copy, Debug, Default)]
struct Acc {
    n: u64,
    level: [Moments; NM],
    /// Races whose comparison has the same number of runners in the group.
    paired_n: u64,
    change: [Moments; NM],
}

impl Acc {
    fn add(&mut self, a: &Sum, vs: &Sum) {
        self.n += a.n as u64;
        for (m, x) in self.level.iter_mut().zip(a.x) {
            m.add(x);
        }
        if a.n == vs.n {
            self.paired_n += a.n as u64;
            for (i, m) in self.change.iter_mut().enumerate() {
                m.add(a.x[i] - vs.x[i]);
            }
        }
    }

    /// `level,change,change_se` per measure, each per runner.
    fn csv(&self) -> String {
        let mut s = String::new();
        for i in 0..NM {
            let (l, c) = (&self.level[i], &self.change[i]);
            let per = |m: &Moments, n: u64, x: f64| x * m.n as f64 / n as f64;
            let _ = write!(s, ",{:.5}", per(l, self.n, l.mean()));
            if self.paired_n == 0 || c.n < 2 {
                s.push_str(",,");
            } else {
                let _ = write!(
                    s,
                    ",{:.5},{:.5}",
                    per(c, self.paired_n, c.mean()),
                    per(c, self.paired_n, c.sd() / (c.n as f64).sqrt())
                );
            }
        }
        s
    }

    fn header() -> String {
        MEASURES
            .iter()
            .map(|m| format!(",{m},{m}_change,{m}_change_se"))
            .collect()
    }
}

fn se(m: &Moments) -> f64 {
    m.sd() / (m.n as f64).sqrt()
}

// ---------------------------------------------------------------------------------------------------------- line-ups

/// Style group of a line-up seat.
fn role(s: Style) -> usize {
    match s {
        Style::Runaway => 0,
        Style::Front => 1,
        Style::Pace => 2,
        Style::Late | Style::End => 3,
    }
}

/// The ten runners of a line-up (slots 0-4 are team A): each team takes the first runners of its own lists.
pub fn lineup_field(t: &Lineup, pool: &[[Vec<Variant>; 4]; 2]) -> Vec<Variant> {
    let mut v = Vec::with_capacity(10);
    for (team, n) in [t.a, t.b].iter().enumerate() {
        for k in 0..4 {
            v.extend_from_slice(&pool[team][k][..n[k]]);
        }
    }
    v
}

/// Compares the line-ups on every course against each other. All line-ups of a race share the seed, the conditions
/// and the drawn runners. Two files per course: team A's points, and every style on both teams.
pub fn lineups(
    cfg: &DraftConfig,
    data: &GameData,
    header: &str,
    out: &Path,
    threads: usize,
) -> Result<(), String> {
    let n = cfg.next.as_ref().ok_or("config has no next block")?;
    let l = n
        .lineups
        .as_ref()
        .ok_or("config has no next.lineups block")?;
    let fields = Fields::new(cfg, data, true)?;
    let base = start_of(cfg, "next.lineups");
    let capable: Vec<usize> = (0..cfg.roster.len())
        .filter(|&u| cfg.roster[u].runaway_capable())
        .collect();
    // Most runners any line-up needs, per team and group.
    let most = |team: usize, k: usize| {
        l.types
            .iter()
            .map(|t| if team == 0 { t.a[k] } else { t.b[k] })
            .max()
            .unwrap()
    };
    let (ra, rb) = (most(0, 0), most(1, 0));
    let dir = out.join("lineups");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for m in 0..cfg.maps.len() {
        let id = cfg.maps[m].course_set_id;
        let p = dir.join(format!("{id}.csv"));
        if p.exists() {
            continue;
        }
        let realistic: Vec<usize> = capable
            .iter()
            .copied()
            .filter(|&u| cfg.eligible(data, u, Style::Runaway, &cfg.maps[m]))
            .collect();
        // Per line-up: team A points histogram, change against `vs`, races with a runner past the limit, and per team
        // and style the runner measures.
        let mut hist = vec![[0u64; 8]; l.types.len()];
        let mut change = vec![Moments::default(); l.types.len()];
        let mut past = vec![0u64; l.types.len()];
        let mut acc = vec![[[Acc::default(); 5]; 2]; l.types.len()];
        type Row = Vec<(i32, bool, [[Sum; 5]; 2])>;
        ordered_parallel(
            l.races as usize,
            threads,
            |i| -> Result<Row, String> {
                let key =
                    run::alloc_key(cfg.base_seed, base + m as u64 * l.races as u64 + i as u64);
                let mut rng = Rng::new(splitmix64(key ^ TAG_FIELD));
                let map = with_conditions(cfg, m, key);
                // Realistic Runaways first; the others only run when a line-up needs more.
                let (mut good, mut rest) = (realistic.clone(), capable.clone());
                rest.retain(|u| !good.contains(u));
                let mut runs = Vec::new();
                while runs.len() < ra + rb {
                    let from = if good.is_empty() {
                        &mut rest
                    } else {
                        &mut good
                    };
                    let u = from.swap_remove(rng.below(from.len()));
                    runs.push(Variant {
                        uma: u,
                        style: Style::Runaway,
                    });
                }
                // Dealt in turn, A first, so a team keeps its Runaways whatever the other team fields. Only drawn
                // outfits are kept out of the other seats, in every line-up, so that those seats stay the same.
                let mut used: HashSet<i32> = runs.iter().map(|v| fields.cards[v.uma]).collect();
                let mut far: HashSet<Variant> = runs
                    .iter()
                    .copied()
                    .filter(|v| !realistic.contains(&v.uma))
                    .collect();
                let mut pool: [[Vec<Variant>; 4]; 2] = Default::default();
                for v in runs {
                    let a_turn = pool[0][0].len() < ra
                        && (pool[0][0].len() <= pool[1][0].len() || pool[1][0].len() == rb);
                    pool[!a_turn as usize][0].push(v);
                }
                for k in 1..4 {
                    let (na, nb) = (most(0, k), most(1, k));
                    let (drawn, extra) = fields.draw_topped_up(&mut rng, m, na + nb, |v| {
                        role(v.style) == k && !used.contains(&fields.cards[v.uma])
                    })?;
                    used.extend(drawn.iter().map(|v| fields.cards[v.uma]));
                    far.extend(&drawn[drawn.len() - extra..]);
                    // Dealt in turn, so the runners past the limit are the last ones on both teams.
                    for v in drawn {
                        let a_turn = pool[0][k].len() < na
                            && (pool[0][k].len() <= pool[1][k].len() || pool[1][k].len() == nb);
                        pool[!a_turn as usize][k].push(v);
                    }
                }
                Ok(l.types
                    .iter()
                    .map(|t| {
                        let v = lineup_field(t, &pool);
                        let field: Vec<_> =
                            v.iter().map(|&v| (v, listed(cfg, data, v, &map))).collect();
                        let res = race(cfg, data, &map, &field, key);
                        let mut s = [[Sum::default(); 5]; 2];
                        for r in &res {
                            s[r.slot / 5][r.style as usize].add(r);
                        }
                        (
                            run::team_points(&res)[0],
                            v.iter().any(|x| far.contains(x)),
                            s,
                        )
                    })
                    .collect())
            },
            |r| {
                let row = r.map_err(std::io::Error::other)?;
                for (i, (pts, far, s)) in row.iter().enumerate() {
                    let vs = &row[l.types[i].vs];
                    hist[i][*pts as usize] += 1;
                    change[i].add((pts - vs.0) as f64);
                    past[i] += *far as u64;
                    for t in 0..2 {
                        for k in 0..5 {
                            if s[t][k].n > 0 {
                                acc[i][t][k].add(&s[t][k], &vs.2[t][k]);
                            }
                        }
                    }
                }
                Ok(())
            },
        )
        .map_err(|e| e.to_string())?;
        let name = |t: Team4| t.map(|x| x.to_string()).join("-");
        let mut text = format!(
            "{header}course_set_id,lineup,a,b,vs,races,past_limit_share,a0,a1,a2,a3,a4,a5,a6,a7,change,change_se\n"
        );
        let mut styles = format!(
            "{header}course_set_id,lineup,a,b,team,style,runners{}\n",
            Acc::header()
        );
        for (i, t) in l.types.iter().enumerate() {
            let h = hist[i].map(|x| x.to_string()).join(",");
            let _ = writeln!(
                text,
                "{id},{i},{},{},{},{},{:.4},{h},{:.5},{:.5}",
                name(t.a),
                name(t.b),
                t.vs,
                l.races,
                past[i] as f64 / l.races as f64,
                change[i].mean(),
                se(&change[i])
            );
            for (team, a) in ["a", "b"].iter().zip(&acc[i]) {
                for (s, x) in Style::ALL.iter().zip(a).filter(|x| x.1.n > 0) {
                    let _ = writeln!(
                        styles,
                        "{id},{i},{},{},{team},{},{}{}",
                        name(t.a),
                        name(t.b),
                        s.name(),
                        x.n,
                        x.csv()
                    );
                }
            }
        }
        write_atomic(&dir.join(format!("{id}_styles.csv")), &styles)?;
        write_atomic(&p, &text)?;
        println!(
            "lineups: {} ({} of {})",
            cfg.maps[m].name,
            m + 1,
            cfg.maps.len()
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------- picks

/// Team points per race above the average realistic pick of the course, per pick and map (None: not realistic there).
pub type Gains = BTreeMap<Variant, Vec<Option<f64>>>;

fn rows(p: &Path) -> Result<Vec<HashMap<String, String>>, String> {
    let s = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut lines = s.lines().filter(|l| !l.starts_with('#'));
    let head: Vec<&str> = lines.next().unwrap_or("").split(',').collect();
    Ok(lines
        .map(|l| {
            head.iter()
                .map(|h| h.to_string())
                .zip(l.split(',').map(String::from))
                .collect()
        })
        .collect())
}

fn num(r: &HashMap<String, String>, k: &str) -> Result<f64, String> {
    r.get(k)
        .and_then(|x| x.parse().ok())
        .ok_or(format!("bad or missing column {k}"))
}

/// Reads the `score` files of the same output folder.
pub fn read_gains(cfg: &DraftConfig, out: &Path) -> Result<Gains, String> {
    let mut g = Gains::new();
    let by_card: HashMap<i32, usize> = cfg
        .roster
        .iter()
        .enumerate()
        .map(|(i, u)| (u.card_id, i))
        .collect();
    for (m, map) in cfg.maps.iter().enumerate() {
        let p = out.join("score").join(format!("{}.csv", map.course_set_id));
        let r = rows(&p).map_err(|e| format!("{e} (run `score` into this folder first)"))?;
        let mut mean = 0.0;
        for x in &r {
            mean += num(x, "team1")? / r.len() as f64;
        }
        for x in &r {
            let style = Style::ALL
                .into_iter()
                .find(|s| s.name() == x["style"])
                .ok_or("bad style in a score file")?;
            let v = Variant {
                uma: by_card[&(num(x, "card_id")? as i32)],
                style,
            };
            let best = if num(x, "n2")? > 0.0 {
                num(x, "team2")?
            } else {
                num(x, "team1")?
            };
            g.entry(v).or_insert_with(|| vec![None; cfg.maps.len()])[m] = Some(best - mean);
        }
    }
    Ok(g)
}

/// Mean gain of a pick over the map pool (0 where it isn't realistic), and over its best courses that hold `share` of
/// the course weight.
pub fn mean_and_peak(g: &[Option<f64>], w: &[f64], share: f64) -> (f64, f64) {
    let total: f64 = w.iter().sum();
    let mean = g
        .iter()
        .zip(w)
        .map(|(g, w)| g.unwrap_or(0.0) * w)
        .sum::<f64>()
        / total;
    let mut v: Vec<(f64, f64)> = g
        .iter()
        .zip(w)
        .filter_map(|(g, &w)| g.map(|g| (g, w)))
        .collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0));
    let (mut left, mut sum) = (share * total, 0.0);
    for (g, w) in v {
        let x = w.min(left);
        sum += g * x;
        left -= x;
    }
    (mean, sum / (share * total))
}

/// The picks the `warp` and `matches` tools test, best first within each style.
pub fn top_picks(cfg: &DraftConfig, spec: &WarpSpec, g: &Gains) -> Vec<Variant> {
    let w = weights(cfg);
    let mut out = Vec::new();
    for st in Style::ALL {
        let v: Vec<(Variant, (f64, f64))> = g
            .iter()
            .filter(|x| x.0.style == st)
            .map(|(&v, g)| (v, mean_and_peak(g, &w, spec.peak_share)))
            .collect();
        let top = |n: usize, f: &dyn Fn(&(f64, f64)) -> f64| -> Vec<Variant> {
            let mut o: Vec<_> = v.iter().collect();
            o.sort_by(|a, b| f(&b.1).total_cmp(&f(&a.1)).then(a.0.cmp(&b.0)));
            o.into_iter().take(n).map(|x| x.0).collect()
        };
        for v in top(spec.by_mean, &|x| x.0)
            .into_iter()
            .chain(top(spec.by_peak, &|x| x.1))
        {
            if !out.contains(&v) {
                out.push(v);
            }
        }
    }
    out
}

fn weights(cfg: &DraftConfig) -> Vec<f64> {
    let n = cfg.next.as_ref().expect("checked by the caller");
    cfg.maps
        .iter()
        .map(|m| n.course_weights[&m.course_set_id])
        .collect()
}

fn setup(cfg: &DraftConfig, header: &str, out: &Path) -> Result<(Gains, Vec<Variant>), String> {
    let spec = cfg
        .next
        .as_ref()
        .and_then(|n| n.warp.as_ref())
        .ok_or("config has no next.warp block")?;
    let g = read_gains(cfg, out)?;
    let picks = top_picks(cfg, spec, &g);
    let w = weights(cfg);
    let mut s = format!("{header}card_id,name,style,mean_gain,peak_gain\n");
    for v in &picks {
        let (a, b) = mean_and_peak(&g[v], &w, spec.peak_share);
        let u = &cfg.roster[v.uma];
        let _ = writeln!(
            s,
            "{},{},{},{a:.5},{b:.5}",
            u.card_id,
            u.name.replace(',', " "),
            v.style.name()
        );
    }
    write_atomic(&out.join("picks.csv"), &s)?;
    Ok((g, picks))
}

// ---------------------------------------------------------------------------------------------------------- warp

/// The Drafter rates come from a season without the Runaway skill. So the first drawn outfit that scores better as a
/// Runaway on this map than in its drawn style runs as one. At most one per field.
pub(super) fn one_runaway(gains: &Gains, m: usize, field: &mut [Variant]) {
    let gain = |v: Variant| gains.get(&v).and_then(|g| g[m]);
    for v in field {
        let r = Variant {
            style: Style::Runaway,
            ..*v
        };
        if gain(r).is_some_and(|x| gain(*v).is_none_or(|y| x > y)) {
            *v = r;
            return;
        }
    }
}

/// Races every top pick in the seat of a drafted runner, on the same seeds, and measures what changes for the other
/// nine by style. The seat's normal runner is the comparison. The nine are drawn as players draft them, so they hold
/// the other top picks too. Two files per course: by style, and by how many plain Fronts are among the nine.
/// One of the nine can be a Runaway (`one_runaway`).
pub fn warp(
    cfg: &DraftConfig,
    data: &GameData,
    header: &str,
    out: &Path,
    threads: usize,
) -> Result<(), String> {
    let (gains, picks) = setup(cfg, header, out)?;
    let spec = cfg.next.as_ref().unwrap().warp.as_ref().unwrap();
    let fields = Fields::new(cfg, data, true)?;
    let base = start_of(cfg, "next.warp");
    let dir = out.join("warp");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for m in 0..cfg.maps.len() {
        let id = cfg.maps[m].course_set_id;
        let p = dir.join(format!("{id}.csv"));
        if p.exists() {
            continue;
        }
        let here: Vec<Variant> = picks
            .iter()
            .copied()
            .filter(|v| cfg.eligible(data, v.uma, v.style, &cfg.maps[m]))
            .collect();
        let mut team = vec![Moments::default(); here.len()];
        // The sixth group is every Late and End together.
        let mut acc = vec![[Acc::default(); 6]; here.len()];
        // By plain Fronts among the nine (4 = four or more): points and wins of the pick and of the normal runner in
        // the seat, and the change in team points.
        let mut fronts = vec![[[Moments::default(); 5]; 5]; here.len()];
        type Seat = (i32, [Sum; 5], [f64; 2]);
        type Row = Vec<(Seat, Seat)>;
        ordered_parallel(
            spec.races as usize,
            threads,
            |i| -> Result<Row, String> {
                let key = run::alloc_key(
                    cfg.base_seed,
                    base + m as u64 * spec.races as u64 + i as u64,
                );
                let mut rng = Rng::new(splitmix64(key ^ TAG_FIELD));
                let map = with_conditions(cfg, m, key);
                let seat = rng.below(10);
                // Nine others, the seat's normal runner, and a spare for when the pick itself was drawn.
                let mut drawn = fields.draw(&mut rng, Some(m), &HashSet::new(), 11)?;
                one_runaway(&gains, m, &mut drawn);
                let drawn: Vec<(Variant, HorseInput)> = drawn
                    .into_iter()
                    .map(|v| (v, listed(cfg, data, v, &map)))
                    .collect();
                let go = |field: &[(Variant, HorseInput)]| -> Seat {
                    let r = race(cfg, data, &map, field, key);
                    let mut s = [Sum::default(); 5];
                    for x in r.iter().filter(|x| x.slot != seat) {
                        s[x.style as usize].add(x);
                    }
                    let me = &r[seat];
                    (
                        run::team_points(&r)[seat / 5],
                        s,
                        [me.points as f64, (me.place == 1) as u8 as f64],
                    )
                };
                let mut normal: HashMap<Option<usize>, Seat> = HashMap::new();
                let mut row = Row::new();
                for &f in &here {
                    let card = cfg.roster[f.uma].card_id;
                    let own = drawn
                        .iter()
                        .position(|x| cfg.roster[x.0.uma].card_id == card);
                    let own = own.filter(|&k| k < 10);
                    let mut field: Vec<_> = drawn
                        .iter()
                        .enumerate()
                        .filter(|x| Some(x.0) != own)
                        .map(|x| x.1.clone())
                        .take(10)
                        .collect();
                    // The tenth sits in the pick's seat.
                    let normal_runner = field.pop().unwrap();
                    field.insert(seat, normal_runner);
                    let vs = *normal.entry(own).or_insert_with(|| go(&field));
                    field[seat] = (f, listed(cfg, data, f, &map));
                    row.push((go(&field), vs));
                }
                Ok(row)
            },
            |r| {
                for (i, ((t, a, me), (vt, vs, normal))) in
                    r.map_err(std::io::Error::other)?.iter().enumerate()
                {
                    let change = (t - vt) as f64;
                    team[i].add(change);
                    let f = &mut fronts[i][(a[Style::Front as usize].n as usize).min(4)];
                    for (m, x) in f
                        .iter_mut()
                        .zip([me[0], me[1], normal[0], normal[1], change])
                    {
                        m.add(x);
                    }
                    for k in 0..5 {
                        if a[k].n > 0 {
                            acc[i][k].add(&a[k], &vs[k]);
                        }
                    }
                    let back = |s: &[Sum; 5]| s[Style::Late as usize].plus(&s[Style::End as usize]);
                    if back(a).n > 0 {
                        acc[i][5].add(&back(a), &back(vs));
                    }
                }
                Ok(())
            },
        )
        .map_err(|e| e.to_string())?;
        let mut text = format!(
            "{header}course_set_id,card_id,pick_style,races,team_change,team_change_sd,team_change_se,style,runners{}\n",
            Acc::header()
        );
        let groups: Vec<&str> = Style::ALL
            .iter()
            .map(|s| s.name())
            .chain(["late+end"])
            .collect();
        for (i, f) in here.iter().enumerate() {
            for (s, x) in groups.iter().zip(&acc[i]).filter(|x| x.1.n > 0) {
                let _ = writeln!(
                    text,
                    "{id},{},{},{},{:.5},{:.5},{:.5},{},{}{}",
                    cfg.roster[f.uma].card_id,
                    f.style.name(),
                    spec.races,
                    team[i].mean(),
                    team[i].sd(),
                    se(&team[i]),
                    s,
                    x.n,
                    x.csv()
                );
            }
        }
        let mut by = format!(
            "{header}course_set_id,card_id,pick_style,fronts,races,points,win,win_se,normal_points,normal_win,team_change,team_change_se\n"
        );
        for (i, v) in here.iter().enumerate() {
            for (k, x) in fronts[i].iter().enumerate().filter(|x| x.1[0].n > 0) {
                let _ = writeln!(
                    by,
                    "{id},{},{},{k},{},{:.5},{:.5},{:.5},{:.5},{:.5},{:.5},{:.5}",
                    cfg.roster[v.uma].card_id,
                    v.style.name(),
                    x[0].n,
                    x[0].mean(),
                    x[1].mean(),
                    se(&x[1]),
                    x[2].mean(),
                    x[3].mean(),
                    x[4].mean(),
                    se(&x[4])
                );
            }
        }
        write_atomic(&dir.join(format!("{id}_fronts.csv")), &by)?;
        write_atomic(&p, &text)?;
        println!(
            "warp: {} ({} of {})",
            cfg.maps[m].name,
            m + 1,
            cfg.maps.len()
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------------------- matches

/// How the two sides treat the pick. Team A wants it, team B knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scenario {
    pub name: &'static str,
    /// A picks its maps for the pick and vetoes B's worst map for it; otherwise maps go by how often players pick them.
    pub maps_for: bool,
    /// B picks maps that are bad for it, vetoes A's best map for it and picks Umas that do well next to it.
    pub answered: bool,
    /// B spends its first pre-ban on it.
    pub banned: bool,
    /// B spends its Uma veto on it, after A has drafted it.
    pub vetoed: bool,
}

const fn scenario(name: &'static str, x: [bool; 4]) -> Scenario {
    Scenario {
        name,
        maps_for: x[0],
        answered: x[1],
        banned: x[2],
        vetoed: x[3],
    }
}

pub const SCENARIOS: [Scenario; 6] = [
    scenario("plain", [false, false, false, false]),
    scenario("plain_banned", [false, false, true, false]),
    scenario("maps_for_it", [true, false, false, false]),
    scenario("maps_for_it_answered", [true, true, false, false]),
    scenario("maps_for_it_banned", [true, false, true, false]),
    scenario("maps_for_it_vetoed", [true, false, false, true]),
];

/// Drafts matches around one pick by the values in `gains`.
pub struct Drafter<'a> {
    cfg: &'a DraftConfig,
    gains: &'a Gains,
    /// Lowest gain on each map: what an unrealistic pick is worth there.
    floor: Vec<f64>,
    classes: Vec<(usize, bool)>,
    weights: Vec<f64>,
}

/// One drafted match.
#[derive(Clone, Debug, PartialEq)]
pub struct Drafted {
    /// In race order.
    pub maps: Vec<usize>,
    pub a: Vec<Variant>,
    pub b: Vec<Variant>,
}

impl<'a> Drafter<'a> {
    pub fn new(cfg: &'a DraftConfig, data: &GameData, gains: &'a Gains) -> Drafter<'a> {
        Drafter {
            cfg,
            gains,
            floor: (0..cfg.maps.len())
                .map(|m| gains.values().filter_map(|g| g[m]).fold(0.0, f64::min))
                .collect(),
            classes: cfg.maps.iter().map(|m| map_class(data, m)).collect(),
            weights: weights(cfg),
        }
    }

    fn gain(&self, v: Variant, m: usize) -> f64 {
        self.gains
            .get(&v)
            .and_then(|g| g[m])
            .unwrap_or(self.floor[m])
    }

    fn value(&self, v: Variant, maps: &[usize]) -> f64 {
        maps.iter().map(|&m| self.gain(v, m)).sum()
    }

    /// Best style of an outfit over the match's maps, and its value. `shift`: points per race a style gains on a map
    /// from the pick being there. `runaway`: whether Runaway is allowed. A team takes at most one, because the values
    /// are those of a lone Runaway.
    fn best(
        &self,
        u: usize,
        maps: &[usize],
        shift: Option<&[[f64; 5]]>,
        runaway: bool,
    ) -> (Variant, f64) {
        Style::ALL
            .into_iter()
            .filter(|&s| runaway || s != Style::Runaway)
            .filter(|s| self.cfg.roster[u].builds.contains_key(s))
            .map(|style| {
                let v = Variant { uma: u, style };
                let x = maps
                    .iter()
                    .map(|&m| self.gain(v, m) + shift.map_or(0.0, |s| s[m][style as usize]))
                    .sum::<f64>();
                (v, x)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
            .expect("pool outfits have a plain style")
    }

    /// Drafts one match by the config's draft order. Random choices come from `rng` in a fixed order, so scenarios
    /// differ only where their rules do. `pool`: outfits both sides may ban or pick, without the pick.
    #[allow(clippy::too_many_arguments)]
    pub fn draft(
        &self,
        f: Variant,
        sc: Scenario,
        a_side: Side,
        pool: &[usize],
        shift: &[[f64; 5]],
        prebans: &[draftsim::Step],
        rng: &mut Rng,
    ) -> Result<Drafted, String> {
        let cfg = self.cfg;
        let tb_w: Vec<f64> = self
            .classes
            .iter()
            .map(|&c| cfg.tiebreaker_weights.weight(c))
            .collect();
        let tb = rng.weighted(&tb_w);
        let mut picks: [Vec<usize>; 2] = Default::default();
        for st in &cfg.draft.map_steps {
            let (me, a) = (st.side.index(), st.side == a_side);
            match st.action {
                Action::PickMap => {
                    let ok = |m: usize| {
                        let (cat, dirt) = self.classes[m];
                        let mine = &picks[me];
                        m != tb
                            && !picks.iter().flatten().any(|&x| x == m)
                            && (!dirt
                                || mine.iter().filter(|&&x| self.classes[x].1).count()
                                    < cfg.map_rules.max_dirt)
                            && mine.iter().filter(|&&x| self.classes[x].0 == cat).count()
                                < cfg.map_rules.max_per_distance
                    };
                    let w: Vec<f64> = (0..cfg.maps.len())
                        .map(|m| if ok(m) { self.weights[m] } else { 0.0 })
                        .collect();
                    if !w.iter().any(|&x| x > 0.0) {
                        return Err("no legal map pick left".into());
                    }
                    let random = rng.weighted(&w);
                    // Both sides choose among maps players do pick.
                    let legal = (0..cfg.maps.len()).filter(|&m| w[m] > 0.0);
                    let m = if a && sc.maps_for {
                        legal
                            .max_by(|&x, &y| self.gain(f, x).total_cmp(&self.gain(f, y)))
                            .unwrap()
                    } else if !a && sc.answered {
                        legal
                            .min_by(|&x, &y| self.gain(f, x).total_cmp(&self.gain(f, y)))
                            .unwrap()
                    } else {
                        random
                    };
                    picks[me].push(m);
                }
                Action::VetoMap => {
                    let theirs = &mut picks[1 - me];
                    let random = rng.below(theirs.len());
                    let by = |x: &(usize, &usize), y: &(usize, &usize)| {
                        self.gain(f, *x.1).total_cmp(&self.gain(f, *y.1))
                    };
                    let k = if a && sc.maps_for {
                        theirs.iter().enumerate().min_by(by).unwrap().0
                    } else if !a && sc.answered {
                        theirs.iter().enumerate().max_by(by).unwrap().0
                    } else {
                        random
                    };
                    theirs.remove(k);
                }
                x => return Err(format!("{x:?} in map_steps")),
            }
        }
        let mut maps = Vec::new();
        for t in &cfg.map_rules.race_order {
            if t == "TB" {
                maps.push(tb);
            } else if let Some((side, k)) = draftsim::parse_order_token(t)
                && let Some(&m) = picks[side.index()].get(k)
            {
                maps.push(m);
            }
        }
        let plan = |side_a: bool, has_pick: bool| {
            (has_pick && if side_a { sc.maps_for } else { sc.answered }).then_some(shift)
        };
        let mut has = !sc.banned;
        let mut left: Vec<usize> = pool.to_vec();
        let mut team: [Vec<Variant>; 2] = Default::default();
        let lone = |t: &[Variant]| t.iter().all(|v| v.style != Style::Runaway);
        let take = |left: &mut Vec<usize>,
                    shift: Option<&[[f64; 5]]>,
                    runaway: bool|
         -> Result<Variant, String> {
            let (k, v) = left
                .iter()
                .enumerate()
                .map(|(k, &u)| (k, self.best(u, &maps, shift, runaway)))
                .max_by(|a, b| a.1.1.total_cmp(&b.1.1).then(b.0.cmp(&a.0)))
                .ok_or("the draft pool ran out")?;
            left.remove(k);
            Ok(v.0)
        };
        let mut must_ban = sc.banned;
        let mut must_pick = !sc.banned;
        for st in prebans.iter().chain(&cfg.draft.uma_steps) {
            let (me, a) = (st.side.index(), st.side == a_side);
            match st.action {
                Action::BanUma if !a && must_ban => must_ban = false,
                Action::BanUma => {
                    take(&mut left, plan(a, has), true)?;
                }
                Action::PickUma if a && must_pick => {
                    must_pick = false;
                    team[me].push(f);
                }
                Action::PickUma => {
                    // A keeps its one Runaway place for the pick until it has drafted it.
                    let free = lone(&team[me]) && !(a && must_pick && f.style == Style::Runaway);
                    let v = take(&mut left, plan(a, has), free)?;
                    team[me].push(v);
                }
                Action::VetoUma => {
                    let theirs = &mut team[1 - me];
                    let k = if !a && sc.vetoed {
                        has = false;
                        theirs
                            .iter()
                            .position(|&v| v == f)
                            .ok_or("the pick was not drafted")?
                    } else {
                        // The strongest one that isn't the pick: only the banned and vetoed scenarios remove it.
                        theirs
                            .iter()
                            .enumerate()
                            .filter(|x| *x.1 != f)
                            .map(|(k, &v)| (k, self.value(v, &maps)))
                            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                            .ok_or("nothing to veto")?
                            .0
                    };
                    theirs.remove(k);
                }
                x => return Err(format!("{x:?} in uma_steps")),
            }
        }
        // Five of the kept Umas run: the pick, then the best over the match's maps.
        let line = |t: &[Variant], side_a: bool| -> Vec<Variant> {
            let mut o: Vec<(Variant, f64)> = t
                .iter()
                .map(|&v| {
                    if v == f {
                        (v, f64::INFINITY)
                    } else {
                        let runaway = v.style == Style::Runaway;
                        self.best(v.uma, &maps, plan(side_a, has), runaway)
                    }
                })
                .collect();
            o.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            o.into_iter()
                .take(cfg.rules.team_size)
                .map(|x| x.0)
                .collect()
        };
        let (ia, ib) = (a_side.index(), a_side.other().index());
        let (a, b) = (line(&team[ia], true), line(&team[ib], false));
        Ok(Drafted { maps, a, b })
    }
}

/// Points per runner each style gains from a pick being in the race, per map, from the `warp` files.
fn read_shift(
    cfg: &DraftConfig,
    out: &Path,
) -> Result<HashMap<(i32, String), Vec<[f64; 5]>>, String> {
    let mut v: HashMap<(i32, String), Vec<[f64; 5]>> = HashMap::new();
    for (m, map) in cfg.maps.iter().enumerate() {
        let p = out.join("warp").join(format!("{}.csv", map.course_set_id));
        for r in rows(&p).map_err(|e| format!("{e} (run `warp` into this folder first)"))? {
            if r["style"] == "late+end" {
                continue;
            }
            let k = (num(&r, "card_id")? as i32, r["pick_style"].clone());
            let s = Style::ALL
                .iter()
                .position(|s| s.name() == r["style"])
                .ok_or("bad style in a warp file")?;
            let x = r["points_change"].parse().unwrap_or(0.0);
            v.entry(k).or_insert_with(|| vec![[0.0; 5]; cfg.maps.len()])[m][s] = x;
        }
    }
    Ok(v)
}

/// Drafts and plays whole matches around every top pick, in every scenario on the same seeds. One csv per pick with a
/// row per match, and `matches_summary.csv`.
pub fn matches(
    cfg: &DraftConfig,
    data: &GameData,
    header: &str,
    out: &Path,
    threads: usize,
) -> Result<(), String> {
    let (gains, picks) = setup(cfg, header, out)?;
    let spec = cfg
        .next
        .as_ref()
        .unwrap()
        .matches
        .as_ref()
        .ok_or("config has no next.matches block")?;
    let shifts = read_shift(cfg, out)?;
    let fields = Fields::new(cfg, data, true)?;
    let base = start_of(cfg, "next.match");
    let d = Drafter::new(cfg, data, &gains);
    let format = cfg.study.as_ref().map(|s| s.format.as_str());
    let format = match format {
        Some(n) => cfg
            .formats
            .iter()
            .find(|f| f.name == n)
            .ok_or("study.format is not in formats")?,
        None => cfg.formats.first().ok_or("no draft format")?,
    };
    let prebans = format.ban_steps();
    let mr = cfg.rules.max_races;
    let dir = out.join("matches");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let none = vec![[0.0; 5]; cfg.maps.len()];
    for (pi, &f) in picks.iter().enumerate() {
        let u = &cfg.roster[f.uma];
        let p = dir.join(format!("{}-{}.csv", u.card_id, f.style.name()));
        if p.exists() {
            continue;
        }
        let shift = shifts
            .get(&(u.card_id, f.style.name().to_string()))
            .unwrap_or(&none);
        let names: Vec<String> = SCENARIOS
            .iter()
            .map(|s| {
                format!(
                    ",{0}_win,{0}_points_a,{0}_points_b,{0}_races,{0}_fronts_a,{0}_fronts_b,{0}_runaways_a,{0}_runaways_b",
                    s.name
                )
            })
            .collect();
        let mut text = format!("{header}card_id,style,match,a_first{}\n", names.concat());
        ordered_parallel(
            spec.matches as usize,
            threads,
            |j| -> Result<String, String> {
                let keys: Vec<u64> = (0..mr)
                    .map(|k| run::alloc_key(cfg.base_seed, base + (j * mr + k) as u64))
                    .collect();
                let mut rng = Rng::new(splitmix64(keys[0] ^ TAG_FIELD));
                let a_side = if rng.below(2) == 0 {
                    Side::First
                } else {
                    Side::Second
                };
                // One more than needed, so that every pick meets the same pool apart from itself.
                let pool: Vec<usize> = fields
                    .draw(&mut rng, None, &HashSet::new(), spec.pool)?
                    .into_iter()
                    .map(|v| v.uma)
                    .filter(|&x| cfg.roster[x].card_id != u.card_id)
                    .collect();
                let mut line = format!(
                    "{},{},{j},{}",
                    u.card_id,
                    f.style.name(),
                    (a_side == Side::First) as u8
                );
                for sc in SCENARIOS {
                    let mut r = Rng::new(splitmix64(keys[0] ^ TAG_CAND));
                    let m = d.draft(f, sc, a_side, &pool, shift, &prebans, &mut r)?;
                    let courses: Vec<CourseSpec> = m
                        .maps
                        .iter()
                        .zip(&keys)
                        .map(|(&x, &k)| with_conditions(cfg, x, k))
                        .collect();
                    let fixed = MatchBuild::new(data, &courses);
                    let o = play_match(&cfg.rules, |k| {
                        let field: Vec<_> =
                            m.a.iter()
                                .chain(&m.b)
                                .map(|&v| {
                                    let input = cfg.roster[v.uma].horse_input_fixed(
                                        v.style,
                                        cfg.motivation,
                                        true,
                                        cfg.stat_override.as_ref(),
                                        cfg.aptitude_rule.as_ref(),
                                        data,
                                        &courses[k],
                                        fixed.as_ref(),
                                    );
                                    (v, input)
                                })
                                .collect();
                        run::team_points(&race(cfg, data, &courses[k], &field, keys[k]))
                    });
                    let count = |t: &[Variant], s: Style| t.iter().filter(|v| v.style == s).count();
                    let _ = write!(
                        line,
                        ",{},{},{},{},{},{},{},{}",
                        (o.winner == Some(Team::A)) as u8,
                        o.points[0],
                        o.points[1],
                        o.races_played,
                        count(&m.a, Style::Front),
                        count(&m.b, Style::Front),
                        count(&m.a, Style::Runaway),
                        count(&m.b, Style::Runaway)
                    );
                }
                line.push('\n');
                Ok(line)
            },
            |r| {
                text.push_str(&r.map_err(std::io::Error::other)?);
                Ok(())
            },
        )
        .map_err(|e| e.to_string())?;
        write_atomic(&p, &text)?;
        println!(
            "matches: {} {} ({} of {})",
            u.name,
            f.style.name(),
            pi + 1,
            picks.len()
        );
    }
    summarize(cfg, header, out, &picks)
}

/// Win rates per scenario, and the differences between scenarios on the same matches.
const DIFFS: [(&str, usize, usize); 6] = [
    ("having_it", 0, 1),
    ("maps_for_it", 2, 0),
    ("not_banning", 2, 4),
    ("not_vetoing", 2, 5),
    ("answer_helps", 2, 3),
    ("left_after_answer", 3, 4),
];

fn summarize(cfg: &DraftConfig, header: &str, out: &Path, picks: &[Variant]) -> Result<(), String> {
    let mut s = format!("{header}card_id,name,style,measure,matches,value,se\n");
    for f in picks {
        let u = &cfg.roster[f.uma];
        let r = rows(
            &out.join("matches")
                .join(format!("{}-{}.csv", u.card_id, f.style.name())),
        )?;
        let mut win = [Moments::default(); SCENARIOS.len()];
        let mut diff = [Moments::default(); DIFFS.len()];
        for x in &r {
            let mut w = [0.0; SCENARIOS.len()];
            for (w, sc) in w.iter_mut().zip(SCENARIOS) {
                *w = num(x, &format!("{}_win", sc.name))?;
            }
            for (a, x) in win.iter_mut().zip(w) {
                a.add(x);
            }
            for (a, d) in diff.iter_mut().zip(DIFFS) {
                a.add(w[d.1] - w[d.2]);
            }
        }
        let names = SCENARIOS
            .iter()
            .map(|x| format!("win:{}", x.name))
            .chain(DIFFS.iter().map(|d| format!("change:{}", d.0)));
        for (n, m) in names.zip(win.iter().chain(&diff)) {
            let _ = writeln!(
                s,
                "{},{},{},{n},{},{:.5},{:.5}",
                u.card_id,
                u.name.replace(',', " "),
                f.style.name(),
                m.n,
                m.mean(),
                se(m)
            );
        }
    }
    write_atomic(&out.join("matches_summary.csv"), &s)
}
