//! Next-version tools (docs/next-version.md): tune every build from one stat and skill budget, score every realistic
//! pick on every course, and compare line-ups and picks (src/draft/warp.rs). Each tool reads the `next` block of a
//! draft config, draws season, weather and ground from `conditions`, and can be stopped and started again: every
//! finished step is a file in `--out`.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::data::GameData;
use crate::draft::config::{CourseSpec, RUNAWAY_SKILL_ID, Style};
use crate::draft::draftsim::{self, DraftConfig, Rng, Variant, map_class};
use crate::draft::experiment::{Moments, ordered_parallel};
use crate::draft::rules::Team;
use crate::draft::run::{self, RunnerResult, SlotSpec, splitmix64};
use crate::draft::warp::{LineupSpec, MatchSpec, WarpSpec};

pub(crate) const TAG_FIELD: u64 = 0x4E58_464C; // "NXFL"
const TAG_COND: u64 = 0x4E58_434F; // "NXCO"
pub(crate) const TAG_CAND: u64 = 0x4E58_4341; // "NXCA"

/// Styles a plain opponent can run.
pub(crate) const PLAIN: [Style; 4] = [Style::Front, Style::Pace, Style::Late, Style::End];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NextSpec {
    /// Share of each non-Runaway style in a race (Drafter Season 3). Sets the style mix of the even opponents.
    pub style_mix: BTreeMap<Style, f64>,
    /// course_set_id -> card_id -> style -> how often it is drafted there (any positive scale).
    pub drafted: BTreeMap<i32, BTreeMap<i32, BTreeMap<Style, f64>>>,
    /// Course weights by course_set_id (Drafter pick share).
    pub course_weights: BTreeMap<i32, f64>,
    /// Study stages (P1, P2, P4) draw opponents from `drafted` instead of evenly from the roster.
    #[serde(default)]
    pub study_fields: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tune: Option<TuneSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score: Option<ScoreSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lineups: Option<LineupSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warp: Option<WarpSpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matches: Option<MatchSpec>,
}

/// One rung of a search: how many candidates stay in and how many races each of them runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rung {
    pub keep: usize,
    pub races: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TuneSpec {
    /// Total of the five stats, the same for every build.
    pub stat_total: i32,
    /// Lowest and highest value of [speed, stamina, pow, guts, wiz], the same for every style.
    pub stat_lo: [i32; 5],
    pub stat_hi: [i32; 5],
    /// Style -> [speed, stamina, pow, guts, wiz] to start from (any total; it is scaled to `stat_total`).
    pub start: BTreeMap<Style, [i32; 5]>,
    pub skill_budget: i32,
    /// Stat and shared-skill searches: the first rung holds every candidate; the last rung picks the winner.
    pub rungs: Vec<Rung>,
    /// Own-skill search per Uma.
    pub own_rungs: Vec<Rung>,
    /// Times the stat and shared-skill searches are repeated, each against the builds of the round before.
    pub rounds: u32,
    /// After the rounds: shared skills that don't earn their cost are taken out of the order for good.
    pub drop: DropSpec,
    pub stamina: StaminaSpec,
    pub book: SkillBook,
}

/// Stamina moves on top of the style's line, paid for by the other four stats: first per style and course, then, with
/// the final kits, per Uma, style and cell. An Uma whose skills cost stamina gets more of it only if that wins points.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaminaSpec {
    pub shifts: Vec<i32>,
    pub course_rungs: Vec<Rung>,
    pub uma_rungs: Vec<Rung>,
}

/// The kit without each of its shared skills in turn runs `screen` races; then the kit without the 1, 2, ... `most`
/// skills whose removal helped most runs `last` new races against the full kit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DropSpec {
    pub screen: u32,
    pub most: usize,
    pub last: u32,
}

/// Everything the kit filler needs, from tools/make_next_configs.py.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillBook {
    /// skill id -> [nominal SP cost (cumulative over its chain), chain id, rank in the chain].
    pub skills: BTreeMap<i32, [i32; 3]>,
    /// Style -> course_set_id -> skills whose static conditions rule them out there.
    pub blocked: BTreeMap<Style, BTreeMap<i32, Vec<i32>>>,
    /// Style -> distance category (0-3) -> shared skills with the share of logged builds that run them.
    pub shared: BTreeMap<Style, [Vec<(i32, f64)>; 4]>,
    /// card_id -> unique skill id.
    pub unique: BTreeMap<i32, i32>,
    pub unique_level: i32,
    /// course_set_id -> card_id -> style -> inherited uniques.
    pub inherits: BTreeMap<i32, BTreeMap<i32, BTreeMap<Style, Vec<i32>>>>,
    /// card_id -> style -> own gold and white skills in fill order, and whether the starting build takes each.
    pub own: BTreeMap<i32, BTreeMap<Style, Vec<(i32, bool)>>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScoreSpec {
    /// Races per realistic pick and course in the first pass.
    pub first: u32,
    /// The best `keep` picks of each style per course then run `second` new races each.
    pub keep: usize,
    pub second: u32,
}

/// A build cell: distance category (0-3) and surface.
pub type Cell = (usize, bool);

fn cell_name(c: Cell) -> String {
    format!(
        "{}-{}",
        if c.1 { "dirt" } else { "turf" },
        ["sprint", "mile", "medium", "long"][c.0]
    )
}

/// Build cells the map pool has.
pub fn cells(cfg: &DraftConfig, data: &GameData) -> Vec<Cell> {
    let mut v: Vec<Cell> = cfg.maps.iter().map(|m| map_class(data, m)).collect();
    v.sort_by_key(|c| (c.1, c.0));
    v.dedup();
    v
}

/// Most cells there can be; the seed layout is sized with it so it needs no game data.
const MAX_CELLS: u64 = 8;
const MAX_OWN: u64 = 24;

fn rung_races(r: &[Rung]) -> u64 {
    r.iter().map(|x| x.races as u64).sum()
}

impl NextSpec {
    /// Seed domains. Candidates of one search share seeds; every rung, search and round has its own.
    pub fn domain_sizes(&self, cfg: &DraftConfig) -> Vec<(String, u64)> {
        let mut v = Vec::new();
        let roles: u64 = cfg.roster.iter().map(|u| u.builds.len() as u64).sum();
        if let Some(s) = &self.score {
            v.push((
                "next.score".into(),
                cfg.maps.len() as u64 * (s.first as u64 + s.second as u64),
            ));
        }
        let maps = cfg.maps.len() as u64;
        if let Some(l) = &self.lineups {
            v.push(("next.lineups".into(), maps * l.races as u64));
        }
        if let Some(w) = &self.warp {
            v.push(("next.warp".into(), maps * w.races as u64));
        }
        if let Some(m) = &self.matches {
            v.push((
                "next.match".into(),
                m.matches as u64 * cfg.rules.max_races as u64,
            ));
        }
        // Last, so dropping the tune block from the tuned config moves no other domain.
        if let Some(t) = &self.tune {
            v.push((
                "next.tune".into(),
                t.rounds as u64 * 2 * Style::ALL.len() as u64 * MAX_CELLS * rung_races(&t.rungs),
            ));
            v.push((
                "next.own".into(),
                roles * MAX_CELLS * rung_races(&t.own_rungs),
            ));
            v.push((
                "next.drop".into(),
                Style::ALL.len() as u64 * MAX_CELLS * (t.drop.screen as u64 + t.drop.last as u64),
            ));
            v.push((
                "next.stamina".into(),
                maps * Style::ALL.len() as u64 * rung_races(&t.stamina.course_rungs)
                    + roles * MAX_CELLS * rung_races(&t.stamina.uma_rungs),
            ));
        }
        v
    }

    pub fn validate(&self, cfg: &DraftConfig) -> Result<(), String> {
        let e = |m: &str| Err(format!("next.{m}"));
        if PLAIN
            .iter()
            .any(|s| !self.style_mix.get(s).is_some_and(|&x| x > 0.0))
        {
            return e("style_mix: every plain style needs a share > 0");
        }
        if self
            .drafted
            .values()
            .flat_map(|m| m.values())
            .flat_map(|m| m.values())
            .any(|&w| !(w >= 0.0 && w.is_finite()))
        {
            return e("drafted: weights must be >= 0");
        }
        for m in &cfg.maps {
            if !self.drafted.contains_key(&m.course_set_id)
                || !self
                    .course_weights
                    .get(&m.course_set_id)
                    .is_some_and(|w| *w >= 0.0)
            {
                return Err(format!(
                    "next: no drafted or course weights for {}",
                    m.course_set_id
                ));
            }
        }
        if cfg.conditions.is_empty() {
            return e("conditions: the config needs a conditions table");
        }
        if cfg.rules.team_size != 5 {
            return e("rules: team_size must be 5");
        }
        let eq = cfg.stat_override.as_ref().and_then(|o| o.equal.as_ref());
        if eq.is_none() {
            return e("stat_override.equal is required (base aptitudes and kits)");
        }
        if let Some(t) = &self.tune {
            let s = &t.stamina;
            if [&s.course_rungs, &s.uma_rungs]
                .iter()
                .any(|r| r.first().is_some_and(|x| x.keep <= s.shifts.len()))
            {
                return e("tune.stamina: the first rung must hold every shift and the start");
            }
            for r in [&t.rungs, &t.own_rungs, &s.course_rungs, &s.uma_rungs] {
                if r.is_empty()
                    || r.iter().any(|x| x.keep == 0 || x.races == 0)
                    || r.windows(2).any(|w| w[1].keep > w[0].keep)
                {
                    return e("tune: rungs need keep >= 1 (never growing) and races >= 1");
                }
            }
            if t.drop.screen == 0 || t.drop.last == 0 {
                return e("tune.drop: races must be >= 1");
            }
            if t.own_rungs[0].keep as u64 > MAX_OWN {
                return e("tune.own_rungs: at most 24 candidates");
            }
            let (lo, hi) = (t.stat_lo.iter().sum::<i32>(), t.stat_hi.iter().sum::<i32>());
            if (0..5).any(|i| t.stat_lo[i] > t.stat_hi[i]) || t.stat_total < lo || t.stat_total > hi
            {
                return e("tune: stat_total does not fit the stat bounds");
            }
            if t.rounds == 0 || Style::ALL.iter().any(|s| !t.start.contains_key(s)) {
                return e("tune: needs rounds >= 1 and a start line for every style");
            }
        }
        if let Some(l) = &self.lineups {
            l.validate(cfg)?;
        }
        if let Some(w) = &self.warp
            && (self.score.is_none()
                || w.races < 2
                || w.by_mean + w.by_peak == 0
                || !(w.peak_share > 0.0 && w.peak_share <= 1.0))
        {
            return e(
                "warp: needs the score block, races >= 2, picks per style and 0 < peak_share <= 1",
            );
        }
        if let Some(m) = &self.matches
            && (self.warp.is_none() || m.matches < 2 || m.pool < 20)
        {
            return e("matches: needs the warp block, matches >= 2 and a pool of at least 20");
        }
        Ok(())
    }
}

/// Weighted opponent draws, realistic picks first.
#[derive(Clone, Debug)]
pub struct Fields {
    /// Card id of each roster entry.
    pub(crate) cards: Vec<i32>,
    per_map: Vec<Vec<(Variant, f64)>>,
    /// Picks past the realistic limit, for fields that run out of realistic runners.
    past_limit: Vec<Vec<Variant>>,
    /// Course-weighted mean over the maps, for whole matches.
    all: Vec<(Variant, f64)>,
}

impl Fields {
    /// The study's drafted fields, when the config asks for them.
    pub fn drafted(cfg: &DraftConfig, data: &GameData) -> Result<Option<Fields>, String> {
        match &cfg.next {
            Some(n) if n.study_fields => Fields::new(cfg, data, true).map(Some),
            _ => Ok(None),
        }
    }

    /// `real`: Drafter rates. Otherwise the same style mix with every realistic Uma of a style equally likely.
    pub fn new(cfg: &DraftConfig, data: &GameData, real: bool) -> Result<Fields, String> {
        let n = cfg.next.as_ref().ok_or("config has no next block")?;
        let mut per_map = Vec::new();
        let mut past_limit = Vec::new();
        let mut all: BTreeMap<Variant, f64> = BTreeMap::new();
        for m in &cfg.maps {
            let mut v: Vec<(Variant, f64)> = Vec::new();
            for st in PLAIN {
                let ok: Vec<usize> = (0..cfg.roster.len())
                    .filter(|&u| {
                        cfg.roster[u].builds.contains_key(&st) && cfg.eligible(data, u, st, m)
                    })
                    .collect();
                for &u in &ok {
                    let w = if real {
                        n.drafted[&m.course_set_id]
                            .get(&cfg.roster[u].card_id)
                            .and_then(|x| x.get(&st))
                            .copied()
                            .unwrap_or(0.0)
                    } else {
                        n.style_mix[&st] / ok.len() as f64
                    };
                    if w > 0.0 {
                        v.push((Variant { uma: u, style: st }, w));
                    }
                }
            }
            let total: f64 = v.iter().map(|x| x.1).sum();
            for (x, w) in &mut v {
                *w /= total;
                *all.entry(*x).or_default() += *w * (n.course_weights[&m.course_set_id] + 1e-9);
            }
            per_map.push(v);
            past_limit.push(
                (0..cfg.roster.len())
                    .flat_map(|u| PLAIN.map(|style| Variant { uma: u, style }))
                    .filter(|v| {
                        cfg.roster[v.uma].builds.contains_key(&v.style)
                            && !cfg.eligible(data, v.uma, v.style, m)
                    })
                    .collect(),
            );
        }
        Ok(Fields {
            cards: cfg.roster.iter().map(|u| u.card_id).collect(),
            per_map,
            past_limit,
            all: all.into_iter().collect(),
        })
    }

    /// `count` different outfits outside `exclude` (card ids), drawn one after another by weight. `map` None: a match.
    /// A few rarely picked dirt courses have too few realistic picks for a full field; see `draw_topped_up`.
    pub fn draw(
        &self,
        rng: &mut Rng,
        map: Option<usize>,
        exclude: &HashSet<i32>,
        count: usize,
    ) -> Result<Vec<Variant>, String> {
        let ok = |v: Variant| !exclude.contains(&self.cards[v.uma]);
        if let Some(m) = map {
            return self.draw_topped_up(rng, m, count, ok).map(|x| x.0);
        }
        let pool = self.all.iter().copied().filter(|x| ok(x.0)).collect();
        let out = self.draw_from(rng, pool, count);
        if out.len() < count {
            return Err(format!("only {} of {count} opponents to draw", out.len()));
        }
        Ok(out)
    }

    /// Like `draw` for the picks `ok` allows, topped up with equally likely picks past the realistic limit when a map
    /// has too few. Also returns how many of the runners are past the limit; they come last.
    pub(crate) fn draw_topped_up(
        &self,
        rng: &mut Rng,
        m: usize,
        count: usize,
        ok: impl Fn(Variant) -> bool,
    ) -> Result<(Vec<Variant>, usize), String> {
        let realistic = self.per_map[m]
            .iter()
            .copied()
            .filter(|x| ok(x.0))
            .collect();
        let mut out = self.draw_from(rng, realistic, count);
        let used: HashSet<i32> = out.iter().map(|v| self.cards[v.uma]).collect();
        let missing = count - out.len();
        if missing > 0 {
            let rest = self.past_limit[m]
                .iter()
                .filter(|v| ok(**v) && !used.contains(&self.cards[v.uma]))
                .map(|&v| (v, 1.0))
                .collect();
            out.extend(self.draw_from(rng, rest, missing));
        }
        if out.len() < count {
            return Err(format!("only {} of {count} runners to draw", out.len()));
        }
        Ok((out, missing))
    }

    /// Up to `count` different outfits from `pool`, one after another by weight.
    fn draw_from(
        &self,
        rng: &mut Rng,
        mut pool: Vec<(Variant, f64)>,
        count: usize,
    ) -> Vec<Variant> {
        let mut out = Vec::with_capacity(count);
        while out.len() < count && !pool.is_empty() {
            let w: Vec<f64> = pool.iter().map(|x| x.1).collect();
            let v = pool[rng.weighted(&w)].0;
            pool.retain(|x| self.cards[x.0.uma] != self.cards[v.uma]);
            out.push(v);
        }
        out
    }
}

/// The map with season, weather and ground drawn from the config's odds, keyed by the race key.
pub(crate) fn with_conditions(cfg: &DraftConfig, m: usize, key: u64) -> CourseSpec {
    let mut map = cfg.maps[m].clone();
    let w: Vec<f64> = cfg.conditions.iter().map(|c| c.weight).collect();
    let c = &cfg.conditions[Rng::new(splitmix64(key ^ TAG_COND)).weighted(&w)];
    map.season = c.season;
    map.weather = c.weather;
    map.ground_condition = c.ground_condition;
    map
}

/// Races ten runners (slots 0-4 are team A) and returns (points per slot, results).
pub(crate) fn race(
    cfg: &DraftConfig,
    data: &GameData,
    map: &CourseSpec,
    field: &[(Variant, crate::api::HorseInput)],
    key: u64,
) -> Vec<RunnerResult> {
    let slots = field
        .iter()
        .enumerate()
        .map(|(i, (v, input))| SlotSpec {
            team: if i < 5 { Team::A } else { Team::B },
            style: v.style,
            input: input.clone(),
        })
        .collect();
    run::run_race(
        data,
        &cfg.rules,
        &run::build_race_slots(cfg.race_type, map, slots, key),
    )
}

/// Engine input of a role on a map as the config lists it.
pub(crate) fn listed(
    cfg: &DraftConfig,
    data: &GameData,
    v: Variant,
    map: &CourseSpec,
) -> crate::api::HorseInput {
    cfg.roster[v.uma].horse_input_on(
        v.style,
        cfg.motivation,
        true,
        cfg.stat_override.as_ref(),
        cfg.aptitude_rule.as_ref(),
        data,
        map,
    )
}

// ---------------------------------------------------------------------------------------------------------- builds

/// The kit of one runner, filled in order within the budget: unique, Runaway skill, inherited uniques, own skills in
/// `own`, then shared skills in `shared` order. A skill that can't fire on the course, or would pass the budget, is
/// skipped; a higher skill of a chain replaces the lower one and costs the difference.
pub fn fill_kit(
    book: &SkillBook,
    budget: i32,
    card: i32,
    style: Style,
    course: i32,
    own: Option<&[i32]>,
    shared: &[i32],
) -> Vec<[i32; 2]> {
    let blocked = &book.blocked[&style][&course];
    // chain -> (id, rank, cost), and the fill order
    let mut kit: BTreeMap<i32, (i32, i32, i32)> = BTreeMap::new();
    let mut order: Vec<i32> = Vec::new();
    let mut spent = 0;
    let mut add = |id: i32, must: bool| {
        let [cost, chain, rank] = book.skills[&id];
        if !must && blocked.contains(&id) {
            return;
        }
        let old = kit.get(&chain).copied();
        if old.is_some_and(|o| o.0 == id || o.1 >= rank) {
            return;
        }
        let next = spent - old.map_or(0, |o| o.2) + cost;
        if !must && next > budget {
            return;
        }
        if let Some(o) = old {
            order.retain(|&x| x != o.0);
        }
        spent = next;
        kit.insert(chain, (id, rank, cost));
        order.push(id);
    };
    let unique = book.unique[&card];
    if own.is_some() {
        add(unique, true);
    }
    if style == Style::Runaway {
        add(RUNAWAY_SKILL_ID, true);
    }
    for &s in &book.inherits[&course][&card][&style] {
        add(s, false);
    }
    for &s in own.unwrap_or(&[]) {
        add(s, false);
    }
    for &s in shared {
        add(s, false);
    }
    order
        .into_iter()
        .map(|s| [s, if s == unique { book.unique_level } else { 1 }])
        .collect()
}

/// Nominal SP cost of a filled kit (one skill per chain).
pub fn kit_cost(book: &SkillBook, kit: &[[i32; 2]]) -> i32 {
    kit.iter().map(|k| book.skills[&k[0]][0]).sum()
}

/// The builds a tuning run holds at one moment.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Builds {
    pub lines: BTreeMap<(Style, Cell), [i32; 5]>,
    pub shared: BTreeMap<(Style, Cell), Vec<i32>>,
    /// Own skills per (card, style, cell); a missing entry is the starting choice.
    pub own: BTreeMap<(i32, Style, Cell), Vec<i32>>,
    /// Stamina moves by style and map index, and by Uma, style and cell. They add up.
    pub course_shift: BTreeMap<(Style, usize), i32>,
    pub uma_shift: BTreeMap<(i32, Style, Cell), i32>,
}

/// `line` with `shift` more Stamina (inside the bounds) and the same total: the other four stats pay evenly.
pub fn with_stamina(line: [i32; 5], shift: i32, t: &TuneSpec) -> [i32; 5] {
    if shift == 0 {
        return line;
    }
    let (mut v, mut lo, mut hi) = (line, t.stat_lo, t.stat_hi);
    let room: i32 = [0, 2, 3, 4]
        .iter()
        .map(|&i| {
            if shift > 0 {
                v[i] - lo[i]
            } else {
                hi[i] - v[i]
            }
        })
        .sum();
    let to = (v[1] + shift).clamp(lo[1], hi[1]);
    let to = to.clamp(v[1] - room, v[1] + room);
    (v[1], lo[1], hi[1]) = (to, to, to);
    scale_line(v, t.stat_total, lo, hi)
}

/// Moves `line` to a total of `total` inside the bounds, spreading the change 10 points at a time over the stats that
/// still have room.
pub fn scale_line(line: [i32; 5], total: i32, lo: [i32; 5], hi: [i32; 5]) -> [i32; 5] {
    let mut v = line;
    for i in 0..5 {
        v[i] = v[i].clamp(lo[i], hi[i]);
    }
    let mut i = 0;
    loop {
        let d = total - v.iter().sum::<i32>();
        if d == 0 {
            return v;
        }
        let room = if d > 0 { hi[i] - v[i] } else { v[i] - lo[i] };
        v[i] += d.signum() * d.abs().min(10).min(room);
        i = (i + 1) % 5;
    }
}

/// `n` stat lines of one total: the start line, then half anywhere inside the bounds and half small trades around the
/// start line. The random numbers do not depend on the style, so every style gets the same kind of tries.
pub fn stat_candidates(start: [i32; 5], n: usize, t: &TuneSpec, seed: u64) -> Vec<[i32; 5]> {
    let mut rng = Rng::new(seed);
    let mut out = vec![start];
    let inside = |v: &[i32; 5]| (0..5).all(|i| v[i] >= t.stat_lo[i] && v[i] <= t.stat_hi[i]);
    let mut guard = 0;
    while out.len() < n && guard < 1_000_000 {
        guard += 1;
        let mut v = start;
        if out.len() % 2 == 1 {
            for i in 0..4 {
                v[i] = t.stat_lo[i]
                    + 10 * rng.below((t.stat_hi[i] - t.stat_lo[i]) as usize / 10 + 1) as i32;
            }
            v[4] = t.stat_total - v[..4].iter().sum::<i32>();
        } else {
            for _ in 0..1 + rng.below(2) {
                let i = rng.below(5);
                let j = (i + 1 + rng.below(4)) % 5;
                let d = 10 * (5 + rng.below(16) as i32);
                v[i] += d;
                v[j] -= d;
            }
        }
        if inside(&v) && !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

/// `n` fill orders of the shared skills: the start order, then random orders in which a skill's chance to come early
/// follows its share of logged builds, from close to that ranking to nearly free.
pub fn order_candidates(start: &[i32], share: &[(i32, f64)], n: usize, seed: u64) -> Vec<Vec<i32>> {
    let mut rng = Rng::new(seed);
    let mut out = vec![start.to_vec()];
    let mut guard = 0;
    while out.len() < n && guard < 100 * n {
        guard += 1;
        let spread = [0.25, 0.5, 1.0, 2.0][out.len() % 4];
        let mut v: Vec<(f64, i32)> = share
            .iter()
            .map(|&(s, p)| {
                let u = ((rng.next() >> 11) as f64 + 0.5) / (1u64 << 53) as f64;
                (p.max(1e-3).ln() - spread * (-u.ln()).ln(), s)
            })
            .collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        let o: Vec<i32> = v.into_iter().map(|x| x.1).collect();
        if !out.contains(&o) {
            out.push(o);
        }
    }
    out
}

/// One candidate's result in one rung.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub struct RungRow {
    pub rung: usize,
    pub candidate: usize,
    pub races: u64,
    pub own: f64,
    pub team: f64,
    /// Own points minus the start build's on the same races, with its standard error.
    pub gain: f64,
    pub gain_se: f64,
}

/// Successive halving on own points. Candidate 0 is the start build and never drops out, so a new build only wins by
/// beating it in the last rung, whose races nothing else has seen. `eval(rung, alive)` returns, per race, the
/// (own, team) points of every candidate in `alive`.
pub fn search(
    n: usize,
    rungs: &[Rung],
    mut eval: impl FnMut(usize, &[usize]) -> Result<Vec<Vec<(i32, i32)>>, String>,
) -> Result<(usize, Vec<RungRow>), String> {
    let mut alive: Vec<usize> = (0..n).collect();
    let mut log = Vec::new();
    for (ri, r) in rungs.iter().enumerate() {
        alive.truncate(r.keep.max(1));
        let rows = eval(ri, &alive)?;
        let k = alive.len();
        let (mut own, mut team, mut gain) = (
            vec![Moments::default(); k],
            vec![Moments::default(); k],
            vec![Moments::default(); k],
        );
        for row in &rows {
            for (i, &(o, t)) in row.iter().enumerate() {
                own[i].add(o as f64);
                team[i].add(t as f64);
                gain[i].add((o - row[0].0) as f64);
            }
        }
        for i in 0..k {
            log.push(RungRow {
                rung: ri,
                candidate: alive[i],
                races: own[i].n,
                own: own[i].mean(),
                team: team[i].mean(),
                gain: gain[i].mean(),
                gain_se: if gain[i].n < 2 {
                    0.0
                } else {
                    gain[i].sd() / (gain[i].n as f64).sqrt()
                },
            });
        }
        let mut idx: Vec<usize> = (0..k).collect();
        idx.sort_by(|&a, &b| {
            own[b]
                .mean()
                .total_cmp(&own[a].mean())
                .then(alive[a].cmp(&alive[b]))
        });
        if ri + 1 == rungs.len() {
            return Ok((alive[idx[0]], log));
        }
        // The start build stays first in line whatever its rank.
        let next: Vec<usize> = std::iter::once(0)
            .chain(idx.into_iter().map(|i| alive[i]).filter(|&c| c != 0))
            .collect();
        alive = next;
    }
    Err("search needs at least one rung".into())
}

#[derive(Serialize, Deserialize)]
struct StepFile {
    config: String,
    winner: usize,
    log: Vec<RungRow>,
}

struct Tuner<'a> {
    cfg: &'a DraftConfig,
    data: &'a GameData,
    n: &'a NextSpec,
    t: &'a TuneSpec,
    fields: Fields,
    cells: Vec<Cell>,
    threads: usize,
    out: &'a Path,
    hash: String,
    starts: BTreeMap<String, u64>,
}

/// A candidate build: what differs from the current builds for the focal runner.
struct Cand<'a> {
    line: [i32; 5],
    shared: &'a [i32],
    own: Option<&'a [i32]>,
    /// Stamina on top of the moves already chosen.
    shift: i32,
}

/// Whose build a search looks at, and where.
#[derive(Clone, Copy)]
struct Focus {
    style: Style,
    cell: Cell,
    uma: Option<usize>,
    map: Option<usize>,
}

impl Tuner<'_> {
    fn cell_of(&self, m: usize) -> Cell {
        map_class(self.data, &self.cfg.maps[m])
    }

    fn start_own(&self, card: i32, style: Style) -> Vec<i32> {
        self.t.book.own[&card][&style]
            .iter()
            .filter(|x| x.1)
            .map(|x| x.0)
            .collect()
    }

    fn input(
        &self,
        v: Variant,
        m: usize,
        cell: Cell,
        b: &Builds,
        c: Option<&Cand>,
    ) -> crate::api::HorseInput {
        let map = &self.cfg.maps[m];
        let u = &self.cfg.roster[v.uma];
        let line = c.map_or(b.lines[&(v.style, cell)], |c| c.line);
        let shift = b.course_shift.get(&(v.style, m)).unwrap_or(&0)
            + b.uma_shift.get(&(u.card_id, v.style, cell)).unwrap_or(&0)
            + c.map_or(0, |c| c.shift);
        let line = with_stamina(line, shift, self.t);
        let shared = c.map_or(&b.shared[&(v.style, cell)][..], |c| c.shared);
        let start;
        let own = match c
            .and_then(|c| c.own)
            .or(b.own.get(&(u.card_id, v.style, cell)).map(|x| &x[..]))
        {
            Some(o) => o,
            None => {
                start = self.start_own(u.card_id, v.style);
                &start
            }
        };
        let kit = fill_kit(
            &self.t.book,
            self.t.skill_budget,
            u.card_id,
            v.style,
            map.course_set_id,
            Some(own),
            shared,
        );
        tuned_input(self.cfg, v, cell, line, &kit)
    }

    /// Shared skills that make it into at least one kit of the style in the cell, in fill order.
    fn used_shared(&self, style: Style, cell: Cell, b: &Builds) -> Vec<i32> {
        let order = &b.shared[&(style, cell)];
        let mut seen = HashSet::new();
        for u in self.focal_pool(style, cell).0 {
            let card = self.cfg.roster[u].card_id;
            for m in (0..self.cfg.maps.len()).filter(|&m| self.cell_of(m) == cell) {
                let course = self.cfg.maps[m].course_set_id;
                let own = self.start_own(card, style);
                let kit = fill_kit(
                    &self.t.book,
                    self.t.skill_budget,
                    card,
                    style,
                    course,
                    Some(&own),
                    order,
                );
                seen.extend(kit.iter().map(|k| k[0]));
            }
        }
        order.iter().copied().filter(|s| seen.contains(s)).collect()
    }

    /// Races `cands` for one style (or one Uma) in a cell (or on one map) on `races` shared seeds.
    fn eval(
        &self,
        Focus {
            style,
            cell,
            uma,
            map,
        }: Focus,
        b: &Builds,
        cands: &[Cand],
        first: u64,
        races: u32,
    ) -> Result<Vec<Vec<(i32, i32)>>, String> {
        let maps: Vec<usize> = (0..self.cfg.maps.len())
            .filter(|&m| map.map_or(self.cell_of(m) == cell, |x| x == m))
            .collect();
        let w: Vec<f64> = maps
            .iter()
            .map(|&m| self.n.course_weights[&self.cfg.maps[m].course_set_id] + 1e-6)
            .collect();
        let focal = match uma {
            Some(u) => vec![u],
            None => self.focal_pool(style, cell).0,
        };
        let mut rows = Vec::with_capacity(races as usize);
        ordered_parallel(
            races as usize,
            self.threads,
            |i| -> Result<Vec<(i32, i32)>, String> {
                let key = run::alloc_key(self.cfg.base_seed, first + i as u64);
                let mut rng = Rng::new(splitmix64(key ^ TAG_FIELD));
                let m = maps[rng.weighted(&w)];
                let map = with_conditions(self.cfg, m, key);
                let f = Variant {
                    uma: focal[rng.below(focal.len())],
                    style,
                };
                let seat = rng.below(10);
                let ex = HashSet::from([self.cfg.roster[f.uma].card_id]);
                let mut field: Vec<(Variant, crate::api::HorseInput)> = self
                    .fields
                    .draw(&mut rng, Some(m), &ex, 9)?
                    .into_iter()
                    .map(|v| (v, self.input(v, m, cell, b, None)))
                    .collect();
                field.insert(seat, (f, crate::api::HorseInput::default()));
                Ok(cands
                    .iter()
                    .map(|c| {
                        field[seat].1 = self.input(f, m, cell, b, Some(c));
                        let r = race(self.cfg, self.data, &map, &field, key);
                        (r[seat].points, run::team_points(&r)[seat / 5])
                    })
                    .collect())
            },
            |r| {
                rows.push(r.map_err(std::io::Error::other)?);
                Ok(())
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(rows)
    }

    /// Umas that stand in for a style in a cell, and whether they are realistic there. With no realistic one (Runaway
    /// on dirt) every Uma of the style is used and the build is marked.
    fn focal_pool(&self, style: Style, cell: Cell) -> (Vec<usize>, bool) {
        let m = (0..self.cfg.maps.len())
            .find(|&m| self.cell_of(m) == cell)
            .expect("cell comes from a map");
        let all: Vec<usize> = (0..self.cfg.roster.len())
            .filter(|&u| self.cfg.roster[u].builds.contains_key(&style))
            .collect();
        let ok: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&u| self.cfg.eligible(self.data, u, style, &self.cfg.maps[m]))
            .collect();
        if ok.is_empty() {
            (all, false)
        } else {
            (ok, true)
        }
    }

    /// Runs one search, or reads its finished step file.
    fn step(
        &self,
        name: &str,
        n: usize,
        rungs: &[Rung],
        first: u64,
        eval: impl Fn(&[usize], u64, u32) -> Result<Vec<Vec<(i32, i32)>>, String>,
    ) -> Result<(usize, Vec<RungRow>), String> {
        let p = self.out.join("steps").join(format!("{name}.json"));
        if let Ok(s) = std::fs::read_to_string(&p) {
            let f: StepFile =
                serde_json::from_str(&s).map_err(|e| format!("{}: {e}", p.display()))?;
            if f.config != self.hash {
                return Err(format!(
                    "{} belongs to another config, binary or data",
                    p.display()
                ));
            }
            return Ok((f.winner, f.log));
        }
        let (winner, log) = search(n, rungs, |ri, alive| {
            eval(alive, first + rung_races(&rungs[..ri]), rungs[ri].races)
        })?;
        let f = StepFile {
            config: self.hash.clone(),
            winner,
            log,
        };
        write_atomic(&p, &serde_json::to_string(&f).map_err(|e| e.to_string())?)?;
        println!("{name}: winner {} of {n}", f.winner);
        Ok((f.winner, f.log))
    }
}

pub(crate) fn write_atomic(p: &Path, text: &str) -> Result<(), String> {
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    run::rename_retry(&tmp, p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Engine input of a tuned build: base aptitudes with the realistic raise, a complete stat line and a kit.
fn tuned_input(
    cfg: &DraftConfig,
    v: Variant,
    cell: Cell,
    line: [i32; 5],
    kit: &[[i32; 2]],
) -> crate::api::HorseInput {
    let u = &cfg.roster[v.uma];
    let o = cfg.stat_override.as_ref().expect("checked by validate()");
    let a = &o.equal.as_ref().expect("checked by validate()").aptitudes[&u.card_id];
    let (mut dist, mut style, mut ground) = (a.distance, a.style, a.ground);
    let si = v.style.engine_running_style() as usize - 1;
    let g = draftsim::raise_total(
        [dist[cell.0], ground[cell.1 as usize], style[si]],
        o.aptitude_total.unwrap_or(0),
    );
    (dist[cell.0], ground[cell.1 as usize], style[si]) = (g[0], g[1], g[2]);
    let mut one = draftsim::RosterUma {
        name: u.name.clone(),
        chara_id: u.chara_id,
        card_id: u.card_id,
        builds: BTreeMap::new(),
    };
    one.builds.insert(
        v.style,
        draftsim::UmaStats {
            speed: line[0],
            stamina: line[1],
            pow: line[2],
            guts: line[3],
            wiz: line[4],
            proper_distance: dist,
            proper_running_style: style,
            proper_ground: ground,
            skills: kit
                .iter()
                .map(|&[id, level]| crate::draft::config::SkillSpec { id, level })
                .collect(),
            spark: false,
        },
    );
    one.horse_input(v.style, cfg.motivation, true)
}

/// Tunes every build and writes `tuned_config.json` (the same config with the tuned builds and no
/// tune block), `tuned_lines.csv`, `tuned_shared.csv`, `tuned_own.csv` and `search_log.csv`.
pub fn tune(
    cfg: &DraftConfig,
    data: &GameData,
    header: &str,
    hash: &str,
    out: &Path,
    threads: usize,
) -> Result<(), String> {
    let n = cfg.next.as_ref().ok_or("config has no next block")?;
    let t = n.tune.as_ref().ok_or("config has no next.tune block")?;
    if cfg.stat_override.as_ref().unwrap().aptitude_total.is_none() {
        return Err("tune needs stat_override.aptitude_total".into());
    }
    std::fs::create_dir_all(out.join("steps")).map_err(|e| e.to_string())?;
    let tn = Tuner {
        cfg,
        data,
        n,
        t,
        fields: Fields::new(cfg, data, true)?,
        cells: cells(cfg, data),
        threads,
        out,
        hash: hash.to_string(),
        starts: draftsim::seed_domains(cfg)
            .into_iter()
            .map(|(d, s, _)| (d, s))
            .collect(),
    };
    let mut b = Builds::default();
    for st in Style::ALL {
        for &c in &tn.cells {
            b.lines.insert(
                (st, c),
                scale_line(t.start[&st], t.stat_total, t.stat_lo, t.stat_hi),
            );
            b.shared.insert(
                (st, c),
                t.book.shared[&st][c.0].iter().map(|x| x.0).collect(),
            );
        }
    }
    let mut log = String::from("step,rung,candidate,races,own,team,gain,gain_se\n");
    let mut note = |name: &str, rows: &[RungRow]| {
        for r in rows {
            let _ = writeln!(
                log,
                "{name},{},{},{},{:.5},{:.5},{:.5},{:.5}",
                r.rung, r.candidate, r.races, r.own, r.team, r.gain, r.gain_se
            );
        }
    };
    let per = rung_races(&t.rungs);
    let size = t.rungs[0].keep;
    for round in 0..t.rounds as u64 {
        // Everyone in a round faces the builds of the round before.
        let mut next = b.clone();
        for (si, st) in Style::ALL.into_iter().enumerate() {
            for (ci, &c) in tn.cells.iter().enumerate() {
                let slot = round * 2 * 5 * MAX_CELLS + (si as u64 * MAX_CELLS + ci as u64) * 2;
                let first = tn.starts["next.tune"] + slot * per;
                let seed = |k: u64| {
                    run::race_key(
                        cfg.base_seed,
                        TAG_CAND,
                        round,
                        (c.0 * 2 + c.1 as usize) as u64,
                        k,
                    )
                };
                let lines = stat_candidates(b.lines[&(st, c)], size, t, seed(0));
                let shared = b.shared[&(st, c)].clone();
                let name = format!("r{}-{}-{}-stats", round + 1, st.name(), cell_name(c));
                let (w, rows) = tn.step(&name, lines.len(), &t.rungs, first, |alive, f, r| {
                    let cands: Vec<Cand> = alive
                        .iter()
                        .map(|&i| Cand {
                            line: lines[i],
                            shared: &shared,
                            own: None,
                            shift: 0,
                        })
                        .collect();
                    tn.eval(
                        Focus {
                            style: st,
                            cell: c,
                            uma: None,
                            map: None,
                        },
                        &b,
                        &cands,
                        f,
                        r,
                    )
                })?;
                note(&name, &rows);
                let line = lines[w];
                next.lines.insert((st, c), line);
                let orders = order_candidates(&shared, &t.book.shared[&st][c.0], size, seed(1));
                let name = format!("r{}-{}-{}-skills", round + 1, st.name(), cell_name(c));
                let (w, rows) =
                    tn.step(&name, orders.len(), &t.rungs, first + per, |alive, f, r| {
                        let cands: Vec<Cand> = alive
                            .iter()
                            .map(|&i| Cand {
                                line,
                                shared: &orders[i],
                                own: None,
                                shift: 0,
                            })
                            .collect();
                        tn.eval(
                            Focus {
                                style: st,
                                cell: c,
                                uma: None,
                                map: None,
                            },
                            &b,
                            &cands,
                            f,
                            r,
                        )
                    })?;
                note(&name, &rows);
                next.shared.insert((st, c), orders[w].clone());
            }
        }
        b = next;
    }
    // Skills that don't pay for themselves, e.g. ones that need company at the front in a kit that runs alone there.
    let per = t.drop.screen as u64 + t.drop.last as u64;
    let mut next = b.clone();
    for (si, st) in Style::ALL.into_iter().enumerate() {
        for (ci, &c) in tn.cells.iter().enumerate() {
            let first = tn.starts["next.drop"] + (si as u64 * MAX_CELLS + ci as u64) * per;
            let line = b.lines[&(st, c)];
            let full = b.shared[&(st, c)].clone();
            let without = |gone: &[i32]| -> Vec<i32> {
                full.iter().copied().filter(|s| !gone.contains(s)).collect()
            };
            let run = |orders: &[Vec<i32>], alive: &[usize], f: u64, r: u32| {
                let cands: Vec<Cand> = alive
                    .iter()
                    .map(|&i| Cand {
                        line,
                        shared: &orders[i],
                        own: None,
                        shift: 0,
                    })
                    .collect();
                tn.eval(
                    Focus {
                        style: st,
                        cell: c,
                        uma: None,
                        map: None,
                    },
                    &b,
                    &cands,
                    f,
                    r,
                )
            };
            let used = tn.used_shared(st, c, &b);
            let mut orders = vec![full.clone()];
            orders.extend(used.iter().map(|&s| without(&[s])));
            let name = format!("drop-{}-{}", st.name(), cell_name(c));
            let rung = [Rung {
                keep: orders.len(),
                races: t.drop.screen,
            }];
            let (_, rows) = tn.step(
                &format!("{name}-one"),
                orders.len(),
                &rung,
                first,
                |a, f, r| run(&orders, a, f, r),
            )?;
            note(&format!("{name}-one"), &rows);
            let mut better: Vec<(f64, i32)> = rows[1..]
                .iter()
                .filter(|x| x.gain > 0.0)
                .map(|x| (x.gain, used[x.candidate - 1]))
                .collect();
            better.sort_by(|x, y| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1)));
            better.truncate(t.drop.most);
            let gone: Vec<i32> = better.into_iter().map(|x| x.1).collect();
            let orders: Vec<Vec<i32>> = (0..=gone.len()).map(|k| without(&gone[..k])).collect();
            if orders.len() < 2 {
                continue;
            }
            let rung = [Rung {
                keep: orders.len(),
                races: t.drop.last,
            }];
            let first = first + t.drop.screen as u64;
            let (w, rows) = tn.step(&name, orders.len(), &rung, first, |a, f, r| {
                run(&orders, a, f, r)
            })?;
            note(&name, &rows);
            next.shared.insert((st, c), orders[w].clone());
        }
    }
    b = next;
    // Stamina for each course. Courses of one cell can differ by 400 m.
    let base = tn.starts["next.stamina"];
    let uma_first =
        base + (cfg.maps.len() * Style::ALL.len()) as u64 * rung_races(&t.stamina.course_rungs);
    let shifts: Vec<i32> = std::iter::once(0)
        .chain(t.stamina.shifts.iter().copied())
        .collect();
    let move_stamina = |name: &str, rungs: &[Rung], first: u64, focus: Focus, b: &Builds| {
        if rungs.is_empty() {
            return Ok((0, Vec::new()));
        }
        let (w, rows) = tn.step(name, shifts.len(), rungs, first, |alive, f, r| {
            let cands: Vec<Cand> = alive
                .iter()
                .map(|&i| Cand {
                    line: b.lines[&(focus.style, focus.cell)],
                    shared: &b.shared[&(focus.style, focus.cell)],
                    own: None,
                    shift: shifts[i],
                })
                .collect();
            tn.eval(focus, b, &cands, f, r)
        })?;
        Ok::<_, String>((shifts[w], rows))
    };
    let mut moves = BTreeMap::new();
    for m in 0..cfg.maps.len() {
        for (si, st) in Style::ALL.into_iter().enumerate() {
            let first =
                base + (m * Style::ALL.len() + si) as u64 * rung_races(&t.stamina.course_rungs);
            let name = format!("stamina-{}-{}", cfg.maps[m].course_set_id, st.name());
            let focus = Focus {
                style: st,
                cell: tn.cell_of(m),
                uma: None,
                map: Some(m),
            };
            let (w, rows) = move_stamina(&name, &t.stamina.course_rungs, first, focus, &b)?;
            note(&name, &rows);
            moves.insert((st, m), w);
        }
    }
    b.course_shift = moves;
    // Own skills, one Uma at a time, against the tuned builds with everyone's starting own skills.
    let per = rung_races(&t.own_rungs);
    let mut own = BTreeMap::new();
    let mut role = 0u64;
    for u in 0..cfg.roster.len() {
        let card = cfg.roster[u].card_id;
        for &st in cfg.roster[u].builds.keys() {
            for (ci, &c) in tn.cells.iter().enumerate() {
                let (pool, realistic) = tn.focal_pool(st, c);
                if !realistic || !pool.contains(&u) {
                    continue;
                }
                let list = &t.book.own[&card][&st];
                let start = tn.start_own(card, st);
                let mut sets = vec![start.clone()];
                for &(s, taken) in list {
                    let courses = cfg.maps.iter().filter(|m| map_class(data, m) == c);
                    if courses
                        .clone()
                        .all(|m| t.book.blocked[&st][&m.course_set_id].contains(&s))
                    {
                        continue;
                    }
                    sets.push(
                        list.iter()
                            .filter(|x| if x.0 == s { !taken } else { x.1 })
                            .map(|x| x.0)
                            .collect(),
                    );
                }
                if sets.len() > t.own_rungs[0].keep {
                    return Err(format!(
                        "card {card} has {} own-skill sets to test, more than own_rungs[0].keep",
                        sets.len()
                    ));
                }
                if sets.len() < 2 {
                    continue;
                }
                let first = tn.starts["next.own"] + (role * MAX_CELLS + ci as u64) * per;
                let name = format!("own-{card}-{}-{}", st.name(), cell_name(c));
                let (w, rows) =
                    tn.step(&name, sets.len(), &t.own_rungs, first, |alive, f, r| {
                        let cands: Vec<Cand> = alive
                            .iter()
                            .map(|&i| Cand {
                                line: b.lines[&(st, c)],
                                shared: &b.shared[&(st, c)],
                                own: Some(&sets[i]),
                                shift: 0,
                            })
                            .collect();
                        tn.eval(
                            Focus {
                                style: st,
                                cell: c,
                                uma: Some(u),
                                map: None,
                            },
                            &b,
                            &cands,
                            f,
                            r,
                        )
                    })?;
                note(&name, &rows);
                own.insert((card, st, c), sets[w].clone());
            }
            role += 1;
        }
    }
    b.own = own;
    for i in 0..cfg.roster.len() {
        let card = cfg.roster[i].card_id;
        for (si, &st) in cfg.roster[i].builds.keys().enumerate() {
            for (ci, &c) in tn.cells.iter().enumerate() {
                let (pool, realistic) = tn.focal_pool(st, c);
                if !realistic || !pool.contains(&i) {
                    continue;
                }
                let role = cfg.roster[..i]
                    .iter()
                    .map(|u| u.builds.len())
                    .sum::<usize>()
                    + si;
                let first = uma_first
                    + (role as u64 * MAX_CELLS + ci as u64) * rung_races(&t.stamina.uma_rungs);
                let name = format!("stamina-{card}-{}-{}", st.name(), cell_name(c));
                let focus = Focus {
                    style: st,
                    cell: c,
                    uma: Some(i),
                    map: None,
                };
                let (w, rows) = move_stamina(&name, &t.stamina.uma_rungs, first, focus, &b)?;
                note(&name, &rows);
                if w != 0 {
                    b.uma_shift.insert((card, st, c), w);
                }
            }
        }
    }
    let done = apply(&tn, &b);
    done.validate()?;
    write_atomic(
        &out.join("tuned_config.json"),
        &serde_json::to_string(&done).map_err(|e| e.to_string())?,
    )?;
    write_atomic(&out.join("search_log.csv"), &format!("{header}{log}"))?;
    let mut s = format!("{header}style,cell,realistic,speed,stamina,pow,guts,wiz\n");
    let mut k = format!("{header}style,cell,shared_order\n");
    for ((st, c), l) in &b.lines {
        let _ = writeln!(
            s,
            "{},{},{},{},{},{},{},{}",
            st.name(),
            cell_name(*c),
            tn.focal_pool(*st, *c).1 as u8,
            l[0],
            l[1],
            l[2],
            l[3],
            l[4]
        );
        let _ = writeln!(
            k,
            "{},{},{}",
            st.name(),
            cell_name(*c),
            join(&b.shared[&(*st, *c)])
        );
    }
    write_atomic(&out.join("tuned_lines.csv"), &s)?;
    write_atomic(&out.join("tuned_shared.csv"), &k)?;
    let mut o = format!("{header}card_id,style,cell,own_skills\n");
    for ((card, st, c), v) in &b.own {
        let _ = writeln!(o, "{card},{},{},{}", st.name(), cell_name(*c), join(v));
    }
    write_atomic(&out.join("tuned_own.csv"), &o)?;
    let mut o = format!("{header}course_set_id,card_id,style,stamina_move\n");
    for ((st, m), x) in &b.course_shift {
        let _ = writeln!(o, "{},,{},{x}", cfg.maps[*m].course_set_id, st.name());
    }
    for ((card, st, c), x) in &b.uma_shift {
        let _ = writeln!(o, "{},{card},{},{x}", cell_name(*c), st.name());
    }
    write_atomic(&out.join("tuned_stamina.csv"), &o)
}

fn join(v: &[i32]) -> String {
    v.iter()
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The config with the tuned builds written into `stat_override`. Its seed ranges are the ones the tuning run left unused.
fn apply(tn: &Tuner, b: &Builds) -> DraftConfig {
    let mut cfg = tn.cfg.clone();
    cfg.label = format!("{}-tuned", cfg.label);
    let o = cfg.stat_override.as_mut().unwrap();
    let e = o.equal.as_mut().unwrap();
    let mut lines = BTreeMap::new();
    let mut table: Vec<Vec<[i32; 2]>> = Vec::new();
    let mut index: BTreeMap<Vec<[i32; 2]>, usize> = BTreeMap::new();
    let (mut kit, mut off) = (BTreeMap::new(), BTreeMap::new());
    for (m, map) in tn.cfg.maps.iter().enumerate() {
        let c = tn.cell_of(m);
        let id = map.course_set_id;
        lines.insert(
            id,
            Style::ALL
                .iter()
                .map(|&s| {
                    (
                        s,
                        with_stamina(b.lines[&(s, c)], b.course_shift[&(s, m)], tn.t),
                    )
                })
                .collect::<BTreeMap<_, _>>(),
        );
        for (own_on, to) in [(true, &mut kit), (false, &mut off)] {
            let mut cards = BTreeMap::new();
            for u in &tn.cfg.roster {
                let mut styles = BTreeMap::new();
                for &st in u.builds.keys() {
                    let own = b
                        .own
                        .get(&(u.card_id, st, c))
                        .cloned()
                        .unwrap_or_else(|| tn.start_own(u.card_id, st));
                    let k = fill_kit(
                        &tn.t.book,
                        tn.t.skill_budget,
                        u.card_id,
                        st,
                        id,
                        own_on.then_some(&own[..]),
                        &b.shared[&(st, c)],
                    );
                    let i = *index.entry(k.clone()).or_insert_with(|| {
                        table.push(k);
                        table.len() - 1
                    });
                    styles.insert(st, i);
                }
                cards.insert(u.card_id, styles);
            }
            to.insert(id, cards);
        }
    }
    o.lines = Some(lines);
    for (&(card, st, c), &x) in &b.uma_shift {
        for (m, map) in tn
            .cfg
            .maps
            .iter()
            .enumerate()
            .filter(|&(m, _)| tn.cell_of(m) == c)
        {
            let line = with_stamina(b.lines[&(st, c)], b.course_shift[&(st, m)] + x, tn.t);
            o.card_lines
                .entry(card)
                .or_default()
                .entry(map.course_set_id)
                .or_default()
                .insert(st, line);
        }
    }
    e.kits = table;
    e.kit = kit;
    e.kit_own_off = off;
    e.label = format!("{}; tuned", e.label);
    cfg.next.as_mut().unwrap().tune = None;
    cfg
}

// ---------------------------------------------------------------------------------------------------------- scores

/// Scores every realistic pick on every course against drafted opponents: `first` races each, then new races for the
/// best `keep` of each style. All picks of a course and pass share seeds, courses and opponents. One csv per course.
pub fn score(
    cfg: &DraftConfig,
    data: &GameData,
    header: &str,
    out: &Path,
    threads: usize,
) -> Result<(), String> {
    let n = cfg.next.as_ref().ok_or("config has no next block")?;
    let s = n.score.as_ref().ok_or("config has no next.score block")?;
    let fields = Fields::new(cfg, data, true)?;
    let base = start_of(cfg, "next.score");
    let per = s.first as u64 + s.second as u64;
    std::fs::create_dir_all(out.join("score")).map_err(|e| e.to_string())?;
    for m in 0..cfg.maps.len() {
        let p = out
            .join("score")
            .join(format!("{}.csv", cfg.maps[m].course_set_id));
        if p.exists() {
            continue;
        }
        let picks: Vec<Variant> = (0..cfg.roster.len())
            .flat_map(|u| {
                cfg.roster[u]
                    .builds
                    .keys()
                    .map(move |&style| Variant { uma: u, style })
            })
            .filter(|v| cfg.eligible(data, v.uma, v.style, &cfg.maps[m]))
            .collect();
        let pass =
            |picks: &[Variant], first: u64, races: u32| -> Result<Vec<[Moments; 2]>, String> {
                let mut acc = vec![[Moments::default(); 2]; picks.len()];
                ordered_parallel(
                    races as usize,
                    threads,
                    |i| -> Result<Vec<(i32, i32)>, String> {
                        let key = run::alloc_key(cfg.base_seed, first + i as u64);
                        let mut rng = Rng::new(splitmix64(key ^ TAG_FIELD));
                        let map = with_conditions(cfg, m, key);
                        let seat = rng.below(10);
                        // Ten opponents; a pick faces the first nine that aren't the pick itself.
                        let opp: Vec<(Variant, crate::api::HorseInput)> = fields
                            .draw(&mut rng, Some(m), &HashSet::new(), 10)?
                            .into_iter()
                            .map(|v| (v, listed(cfg, data, v, &map)))
                            .collect();
                        Ok(picks
                            .iter()
                            .map(|&f| {
                                let card = cfg.roster[f.uma].card_id;
                                let mut field: Vec<_> = opp
                                    .iter()
                                    .filter(|x| cfg.roster[x.0.uma].card_id != card)
                                    .take(9)
                                    .cloned()
                                    .collect();
                                field.insert(seat, (f, listed(cfg, data, f, &map)));
                                let r = race(cfg, data, &map, &field, key);
                                (r[seat].points, run::team_points(&r)[seat / 5])
                            })
                            .collect())
                    },
                    |r| {
                        for (a, (o, t)) in acc.iter_mut().zip(r.map_err(std::io::Error::other)?) {
                            a[0].add(o as f64);
                            a[1].add(t as f64);
                        }
                        Ok(())
                    },
                )
                .map_err(|e| e.to_string())?;
                Ok(acc)
            };
        let first = base + m as u64 * per;
        let a = pass(&picks, first, s.first)?;
        let mut idx: Vec<usize> = (0..picks.len()).collect();
        idx.sort_by(|&x, &y| a[y][1].mean().total_cmp(&a[x][1].mean()).then(x.cmp(&y)));
        let mut kept = [0; Style::ALL.len()];
        let stay: Vec<usize> = idx
            .iter()
            .copied()
            .filter(|&i| {
                let k = &mut kept[picks[i].style as usize];
                *k += 1;
                *k <= s.keep
            })
            .collect();
        let best: Vec<Variant> = stay.iter().map(|&i| picks[i]).collect();
        let second = pass(&best, first + s.first as u64, s.second)?;
        let mut text = format!(
            "{header}course_set_id,card_id,style,n1,own1,team1,team1_se,n2,own2,team2,team2_se\n"
        );
        for &i in &idx {
            let v = picks[i];
            let se = |x: &Moments| x.sd() / (x.n as f64).sqrt();
            let _ = write!(
                text,
                "{},{},{},{},{:.5},{:.5},{:.5}",
                cfg.maps[m].course_set_id,
                cfg.roster[v.uma].card_id,
                v.style.name(),
                a[i][0].n,
                a[i][0].mean(),
                a[i][1].mean(),
                se(&a[i][1])
            );
            match stay.iter().position(|&x| x == i) {
                Some(k) => {
                    let _ = writeln!(
                        text,
                        ",{},{:.5},{:.5},{:.5}",
                        second[k][0].n,
                        second[k][0].mean(),
                        second[k][1].mean(),
                        se(&second[k][1])
                    );
                }
                None => text.push_str(",0,,,\n"),
            }
        }
        write_atomic(&p, &text)?;
        println!(
            "score: {} ({} of {})",
            cfg.maps[m].name,
            m + 1,
            cfg.maps.len()
        );
    }
    Ok(())
}

pub(crate) fn start_of(cfg: &DraftConfig, domain: &str) -> u64 {
    draftsim::seed_domains(cfg)
        .into_iter()
        .find(|d| d.0 == domain)
        .map(|d| d.1)
        .expect("domain exists when its block does")
}

/// Most races a tool can run.
pub fn plan(cfg: &DraftConfig, tool: &str) -> u64 {
    let Some(n) = &cfg.next else { return 0 };
    let search = |r: &[Rung]| {
        r.iter()
            .map(|x| x.keep as u64 * x.races as u64)
            .sum::<u64>()
    };
    let roles: u64 = cfg.roster.iter().map(|u| u.builds.len() as u64).sum();
    let maps = cfg.maps.len() as u64;
    // The starting set and one swap per own skill.
    let own = |t: &TuneSpec| -> u64 {
        let sets =
            |u: &draftsim::RosterUma, s| 1 + t.book.own[&u.card_id].get(s).map_or(0, Vec::len);
        cfg.roster
            .iter()
            .flat_map(|u| u.builds.keys().map(move |s| (u, s)))
            .map(|(u, s)| {
                t.own_rungs
                    .iter()
                    .map(|r| r.keep.min(sets(u, s)) as u64 * r.races as u64)
                    .sum::<u64>()
            })
            .sum()
    };
    match tool {
        "tune" => n.tune.as_ref().map_or(0, |t| {
            t.rounds as u64 * 2 * 5 * MAX_CELLS * search(&t.rungs)
                + MAX_CELLS * own(t)
                + maps * 5 * search(&t.stamina.course_rungs)
                + roles * MAX_CELLS * search(&t.stamina.uma_rungs)
                + 5 * MAX_CELLS
                    * (30 * t.drop.screen as u64 + (t.drop.most as u64 + 1) * t.drop.last as u64)
        }),
        "score" => n.score.as_ref().map_or(0, |s| {
            maps * (roles * s.first as u64
                + Style::ALL.len() as u64 * s.keep as u64 * s.second as u64)
        }),
        "lineups" => n
            .lineups
            .as_ref()
            .map_or(0, |l| maps * l.types.len() as u64 * l.races as u64),
        // A pick's own card can sit in the drawn field, which then needs its own race without the pick: at most 10 more.
        "warp" => n
            .warp
            .as_ref()
            .map_or(0, |w| maps * (w.most_picks() as u64 + 11) * w.races as u64),
        "matches" => n.warp.as_ref().zip(n.matches.as_ref()).map_or(0, |(w, m)| {
            w.most_picks() as u64
                * crate::draft::warp::SCENARIOS.len() as u64
                * m.matches as u64
                * cfg.rules.max_races as u64
        }),
        _ => 0,
    }
}
