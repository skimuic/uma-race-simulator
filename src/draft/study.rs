//! D1 study stages (DESIGN §6.9, reviews/D1-freeze-decisions-chatgpt.md S-01/S-02/S-12/S-13): team-point value
//! tables (VALUE_1 / VALUE_2), legal comparator groups and replacements, P1 marginal team points, P2 winner flips,
//! P3 pre-ban decision dependence and P4 residual points after one-adjustment counters.
//!
//! Stages (`draft5v5 study <cfg> --stage S`), all in one `--out` folder:
//!   value    value-table replicates (replicate 0 = VALUE_1, drives replacements, counters and the P3 drafter;
//!            replicate 1 = VALUE_2, stability report only)
//!   select   CAL_SELECT: P1 of every shortlisted role, then the frozen comparator groups (groups.json); P4 of every
//!            counter policy per group, then the selected counter c* per group (counters.json)
//!   confirm  CAL_CONFIRM: P1, P2 and P4 (c0 and c*) of every group, for publication before MAIN
//!   main     MAIN: the same on fresh seeds, every group on the same blocks (paired excess, C-2), plus P3 drafts
//!   all      value, select, confirm, main in order
//!
//! Isolated design (author Q2, option A): every P1/P2/P4 opportunity holds exactly one focal role in team A; the nine
//! other runners (eleven with P4's opponent bench) are distinct outfits drawn uniformly from the outfits outside every
//! focal group, each in a uniformly drawn non-Runaway style. A group's focal role in an opportunity is its member with
//! the highest VALUE_1 team value there; the replacement is the highest-valued non-Runaway role, other than the
//! focal role, whose outfit is not on the field (ties: seeded tie key). Values are team points per race with no other
//! Runaway (k = 0); a match uses the sum over its maps.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::data::GameData;
use crate::draft::config::{CourseSpec, Style};
use crate::draft::draftsim::{
    self, Ctx, DraftConfig, Rng, Side, UmaPolicy, ValueTable, Variant, map_class, tie_key,
};
use crate::draft::experiment::{Moments, Provenance, ordered_parallel};
use crate::draft::rules::{Team, play_match};
use crate::draft::run::{self, RunnerResult, SlotSpec, splitmix64};

pub const TAG_FIELD: u64 = 0x4649_454C; // "FIEL"
pub const TAG_VETO: u64 = 0x5645_544F; // "VETO"
pub const TAG_STUDY_COND: u64 = 0x5343_4F4E; // "SCON"
pub const TAG_P3: u64 = 0x5033_4452; // "P3DR"
pub const DOMAINS: [&str; 3] = ["CAL_SELECT", "CAL_CONFIRM", "MAIN"];
pub const STUDY_HEADER_FILE: &str = "study_header.txt";

/// Opportunities of one seed domain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainSizes {
    /// P1 race blocks per map.
    #[serde(default)]
    pub p1_blocks: u32,
    /// P2 baseline match blocks.
    #[serde(default)]
    pub p2_matches: u32,
    /// P4 match blocks.
    #[serde(default)]
    pub p4_matches: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudySpec {
    /// The arm the study runs in (must allow Runaways).
    pub arm: String,
    /// Draft format of the P3 drafts (primary: 2 pre-bans).
    pub format: String,
    /// Greedy policy of the P3 drafts (both sides).
    pub policy: String,
    /// Comparator group size. Default: Runaway-capable outfits in the roster (D1 S-02).
    #[serde(default)]
    pub k: Option<usize>,
    /// VALUE_1 shortlist per group = shortlist_factor x k roles (distinct outfits), measured on CAL_SELECT.
    #[serde(default = "three")]
    pub shortlist_factor: usize,
    /// Course weights by course_set_id (Drafter pick frequency). Empty: equal weights. Used to rank roles and to draw
    /// match maps; the P1 estimand applies them in the analysis.
    #[serde(default)]
    pub course_weights: BTreeMap<i32, f64>,
    pub cal_select: DomainSizes,
    pub cal_confirm: DomainSizes,
    pub main: DomainSizes,
    /// P2 reruns per baseline (D1: 4).
    #[serde(default = "four")]
    pub p2_reruns: u32,
    /// P3 drafts (MAIN; D1: 32,768).
    #[serde(default)]
    pub p3_drafts: u32,
    /// Recovery-off check (Sean, 2026-12-16): after MAIN, P1 is rerun on these courses with every HP-recovery
    /// ability set to 0, on the same MAIN.p1 keys (paired with p1_main.csv), into p1_main_norec.csv. Empty = none.
    #[serde(default)]
    pub recovery_off_courses: Vec<i32>,
    /// Own-skills-off check (equal-build arm, Sean 2026-12-17): after MAIN, P1 is rerun on every map with
    /// `stat_override.equal.kit_own_off` (no unique, own gold or own white skills; the shared kit refilled to the same
    /// SP budget), on the same MAIN.p1 keys (paired with p1_main.csv), into p1_main_ownoff.csv.
    #[serde(default)]
    pub own_skills_off: bool,
    /// Arm of the P3 drafts (default: `arm`). The primary P3 draft is the unrestricted open arm, while `arm` may cap
    /// Runaways per race at 1 for the isolated value table; the value stage then also builds this arm's table on the
    /// same value seeds (value_p3.json), as the draft harness does for its arms.
    #[serde(default)]
    pub p3_arm: Option<String>,
    /// What the P4 map vetoes may see (prereg-v6, red-team RT-B-01). `lineup` (v1-v5): each side vetoes the opponent
    /// map worst for it given both teams' lineups, which Drafter does not allow (map picks and vetoes come before
    /// any Uma pick). `blind`: map-stage information only; each side vetoes one opponent map drawn from the block's
    /// veto key, the same in every arm and policy, and the `alt_veto` counter is not available.
    #[serde(default)]
    pub p4_veto: P4Veto,
    /// prereg-v6 (Sean 2026-12-19, red-team A-19): with an equal-build override, every runner of a P2 / P1m / P4 match
    /// keeps one build for the whole schedule (draftsim::MatchBuild). P1 (one race per course) is unchanged.
    #[serde(default)]
    pub eq_match_builds: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum P4Veto {
    #[default]
    Lineup,
    Blind,
}

impl StudySpec {
    /// Counter menu for P4 (selection order = menu order; ties go to the earlier policy).
    pub fn counter_menu(&self) -> Vec<&'static str> {
        COUNTERS
            .iter()
            .copied()
            .filter(|&c| !(self.p4_veto == P4Veto::Blind && c == "alt_veto"))
            .collect()
    }
}

fn three() -> usize {
    3
}
fn four() -> u32 {
    4
}

impl StudySpec {
    pub fn sizes(&self, d: &str) -> &DomainSizes {
        match d {
            "CAL_SELECT" => &self.cal_select,
            "CAL_CONFIRM" => &self.cal_confirm,
            _ => &self.main,
        }
    }

    /// Seed-index domains, laid out after the draft config's own (value tables, draft races).
    pub fn domain_sizes(&self, cfg: &DraftConfig) -> Vec<(String, u64)> {
        let mr = cfg.rules.max_races as u64;
        let mut v = Vec::new();
        for d in DOMAINS {
            let s = self.sizes(d);
            v.push((
                format!("{d}.p1"),
                cfg.maps.len() as u64 * s.p1_blocks as u64,
            ));
            v.push((format!("{d}.p2"), s.p2_matches as u64 * mr));
            v.push((format!("{d}.p4"), s.p4_matches as u64 * mr));
        }
        // P3 draft keys (draft RNG and tie salt), so they move with seed_offset and are audited (Codex, PR 10).
        v.push(("MAIN.p3".into(), self.p3_drafts as u64));
        v
    }

    pub fn validate(&self, cfg: &DraftConfig) -> Result<(), String> {
        if self.own_skills_off
            && cfg
                .stat_override
                .as_ref()
                .and_then(|o| o.equal.as_ref())
                .is_none()
        {
            return Err("study.own_skills_off needs stat_override.equal".into());
        }
        for c in &self.recovery_off_courses {
            if !cfg.maps.iter().any(|m| m.course_set_id == *c) {
                return Err(format!("study.recovery_off_courses: {c} is not a map"));
            }
        }
        let arm = cfg
            .arms
            .iter()
            .find(|a| a.name == self.arm)
            .ok_or(format!("study.arm {:?} is not an arm", self.arm))?;
        if arm.runaway_ban {
            return Err("study.arm must allow Runaways".into());
        }
        if let Some(p) = &self.p3_arm {
            match cfg.arms.iter().find(|a| &a.name == p) {
                Some(a) if !a.runaway_ban => {}
                _ => {
                    return Err(format!(
                        "study.p3_arm {p:?} must be an arm that allows Runaways"
                    ));
                }
            }
        }
        if !cfg.formats.iter().any(|f| f.name == self.format) {
            return Err(format!("study.format {:?} is not a format", self.format));
        }
        match cfg.policies.iter().find(|p| p.name == self.policy) {
            Some(p) if p.uma == UmaPolicy::Greedy => {}
            _ => {
                return Err(format!(
                    "study.policy {:?} must be a greedy policy",
                    self.policy
                ));
            }
        }
        if !self.course_weights.is_empty() {
            for m in &cfg.maps {
                match self.course_weights.get(&m.course_set_id) {
                    Some(&w) if w >= 0.0 && w.is_finite() => {}
                    _ => {
                        return Err(format!(
                            "study.course_weights: no valid weight for {}",
                            m.course_set_id
                        ));
                    }
                }
            }
            if !self.course_weights.values().any(|&w| w > 0.0) {
                return Err("study.course_weights: every weight is 0".into());
            }
        }
        if self.shortlist_factor == 0 || self.k == Some(0) {
            return Err("study: k and shortlist_factor must be >= 1".into());
        }
        if cfg.roster.iter().filter(|u| u.runaway_capable()).count() == 0 {
            return Err("study: the roster has no Runaway-capable outfit".into());
        }
        if self.p2_reruns == 0 && DOMAINS.iter().any(|d| self.sizes(d).p2_matches > 0) {
            return Err("study.p2_reruns must be >= 1".into());
        }
        Ok(())
    }
}

/// A role by outfit and style (stable across roster order).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RoleId {
    pub card_id: i32,
    pub style: Style,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    pub members: Vec<RoleId>,
}

/// Counter policies (D1 S-13 primary menu, author Q1: one adjustment).
pub const COUNTERS: [&str; 4] = ["none", "alt_veto", "bench_swap", "role_swap"];

/// The frozen outputs of the select stage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    pub k: usize,
    /// Group 0 is the focal Runaway group; the rest are the legal comparator groups.
    pub groups: Vec<Group>,
    /// Selected counter policy per group (same order).
    #[serde(default)]
    pub counters: Vec<String>,
}

/// Shared state of a stage.
pub struct Study<'a> {
    pub cfg: &'a DraftConfig,
    pub spec: &'a StudySpec,
    pub data: &'a GameData,
    pub arm_idx: usize,
    pub table: &'a ValueTable,
    pub variants: Vec<Variant>,
    starts: BTreeMap<String, u64>,
    weights: Vec<f64>,
    classes: Vec<(usize, bool)>,
    /// Opponents drawn at drafted rates (`next.study_fields`); None: random outfits in random styles.
    fields: Option<crate::draft::next::Fields>,
}

fn vkey(v: Variant) -> u64 {
    (v.uma * 8 + v.style as usize) as u64
}

/// Highest score, ties by the seeded tie key. Candidates with no score are skipped.
fn best_by(
    cands: impl Iterator<Item = Variant>,
    salt: u64,
    score: impl Fn(Variant) -> Option<f64>,
) -> Option<Variant> {
    let mut best: Option<(Variant, f64)> = None;
    for v in cands {
        let Some(x) = score(v) else { continue };
        let better = match best {
            None => true,
            Some((bv, bx)) => {
                x > bx + 1e-12
                    || ((x - bx).abs() <= 1e-12 && tie_key(salt, vkey(v)) > tie_key(salt, vkey(bv)))
            }
        };
        if better {
            best = Some((v, x));
        }
    }
    best.map(|b| b.0)
}

/// One P1 opportunity's result for one role in the focal slot.
#[derive(Clone, Copy, Debug, Default)]
struct Seat {
    team: i32,
    ind: i32,
    ally_back: i32,
    opp_back: i32,
    opp: i32,
}

fn is_back(s: Style) -> bool {
    matches!(s, Style::Late | Style::End)
}

impl<'a> Study<'a> {
    pub fn new(
        cfg: &'a DraftConfig,
        data: &'a GameData,
        table: &'a ValueTable,
    ) -> Result<Study<'a>, String> {
        let spec = cfg.study.as_ref().ok_or("config has no study block")?;
        let arm_idx = cfg
            .arms
            .iter()
            .position(|a| a.name == spec.arm)
            .ok_or("study.arm")?;
        let variants = draftsim::arm_variants(cfg, &cfg.arms[arm_idx]);
        let starts = draftsim::seed_domains(cfg)
            .into_iter()
            .map(|(n, s, _)| (n, s))
            .collect();
        let weights = cfg
            .maps
            .iter()
            .map(|m| {
                if spec.course_weights.is_empty() {
                    1.0
                } else {
                    spec.course_weights[&m.course_set_id]
                }
            })
            .collect();
        let classes = cfg.maps.iter().map(|m| map_class(data, m)).collect();
        Ok(Study {
            cfg,
            spec,
            data,
            arm_idx,
            table,
            variants,
            starts,
            weights,
            classes,
            fields: crate::draft::next::Fields::drafted(cfg, data)?,
        })
    }

    pub fn k(&self) -> usize {
        self.spec.k.unwrap_or_else(|| {
            self.cfg
                .roster
                .iter()
                .filter(|u| u.runaway_capable())
                .count()
        })
    }

    fn key(&self, domain: &str, index: u64) -> u64 {
        run::alloc_key(self.cfg.base_seed, self.starts[domain] + index)
    }

    pub fn role(&self, v: Variant) -> RoleId {
        RoleId {
            card_id: self.cfg.roster[v.uma].card_id,
            style: v.style,
        }
    }

    pub fn variant(&self, r: RoleId) -> Result<Variant, String> {
        self.variants
            .iter()
            .copied()
            .find(|v| self.role(*v) == r)
            .ok_or(format!(
                "role {}:{} is not in the arm",
                r.card_id,
                r.style.name()
            ))
    }

    fn label(&self, v: Variant) -> String {
        format!("{}:{}", self.cfg.roster[v.uma].card_id, v.style.name())
    }

    /// VALUE_1 team points per race of `v` on `m` with no other Runaway.
    fn tv(&self, v: Variant, m: usize) -> Option<f64> {
        self.table.team_value(v, m, 0)
    }

    /// Whether `v` is a realistic pick on map `m` (always, without `stat_override.aptitude_total`).
    fn eligible(&self, v: Variant, m: usize) -> bool {
        self.cfg
            .eligible(self.data, v.uma, v.style, &self.cfg.maps[m])
    }

    /// Best member on map `m`: among the realistic ones, or among all when none is.
    fn focal_on(&self, members: &[Variant], salt: u64, m: usize) -> Option<Variant> {
        best_by(
            members.iter().copied().filter(|&v| self.eligible(v, m)),
            salt,
            |v| self.tv(v, m),
        )
        .or_else(|| best_by(members.iter().copied(), salt, |v| self.tv(v, m)))
    }

    fn tv_sum(&self, v: Variant, maps: &[usize]) -> Option<f64> {
        maps.iter().map(|&m| self.tv(v, m)).sum()
    }

    /// `count` distinct outfits outside `exclude`, each in a random non-Runaway style.
    fn field(
        &self,
        rng: &mut Rng,
        exclude: &HashSet<i32>,
        count: usize,
    ) -> Result<Vec<Variant>, String> {
        let pool: Vec<usize> = (0..self.cfg.roster.len())
            .filter(|&u| !exclude.contains(&self.cfg.roster[u].card_id))
            .filter(|&u| self.styles(u).next().is_some())
            .collect();
        let cards: BTreeSet<i32> = pool.iter().map(|&u| self.cfg.roster[u].card_id).collect();
        if cards.len() < count {
            return Err(format!(
                "only {} outfits outside the focal groups, need {count}",
                cards.len()
            ));
        }
        let mut used = HashSet::new();
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let u = pool[rng.below(pool.len())];
            if !used.insert(self.cfg.roster[u].card_id) {
                continue;
            }
            let styles: Vec<Style> = self.styles(u).collect();
            out.push(Variant {
                uma: u,
                style: styles[rng.below(styles.len())],
            });
        }
        Ok(out)
    }

    /// Non-Runaway styles of an outfit in the study arm.
    fn styles(&self, u: usize) -> impl Iterator<Item = Style> + '_ {
        self.cfg.roster[u]
            .styles(self.cfg.arms[self.arm_idx].runaway_ban)
            .into_iter()
            .filter(|&s| s != Style::Runaway)
    }

    /// The map with conditions drawn from `cfg.conditions` by weight (keyed by the race key).
    /// The match's fixed equal build (None unless `eq_match_builds` is on and the config has equal kits).
    fn match_build(&self, schedule: &[CourseSpec]) -> Option<draftsim::MatchBuild> {
        let eq = self
            .cfg
            .stat_override
            .as_ref()
            .is_some_and(|o| o.equal.is_some());
        (self.spec.eq_match_builds && eq)
            .then(|| draftsim::MatchBuild::new(self.data, schedule))
            .flatten()
    }

    fn course(&self, m: usize, key: u64) -> CourseSpec {
        let mut map = self.cfg.maps[m].clone();
        if !self.cfg.conditions.is_empty() {
            let total: f64 = self.cfg.conditions.iter().map(|c| c.weight).sum();
            let x = (splitmix64(key ^ TAG_STUDY_COND) >> 11) as f64 / (1u64 << 53) as f64 * total;
            let mut acc = 0.0;
            let mut pick = self.cfg.conditions.last().unwrap();
            for c in &self.cfg.conditions {
                acc += c.weight;
                if x < acc {
                    pick = c;
                    break;
                }
            }
            map.season = pick.season;
            map.weather = pick.weather;
            map.ground_condition = pick.ground_condition;
        }
        map
    }

    /// Runs one race (team A first). `salt`: per-horse RNG mode with (slot, salt) for one slot, 0 for the rest.
    fn race(
        &self,
        map: &CourseSpec,
        a: &[Variant],
        b: &[Variant],
        key: u64,
        salt: Option<(usize, u64)>,
        mb: Option<&draftsim::MatchBuild>,
    ) -> Vec<RunnerResult> {
        let arm = &self.cfg.arms[self.arm_idx];
        let mut slots = Vec::new();
        for (t, l) in [(Team::A, a), (Team::B, b)] {
            for v in l {
                let input = self.cfg.roster[v.uma].horse_input_fixed(
                    v.style,
                    self.cfg.motivation,
                    !arm.runaway_ban,
                    self.cfg.stat_override.as_ref(),
                    self.cfg.aptitude_rule.as_ref(),
                    self.data,
                    map,
                    mb,
                );
                slots.push(SlotSpec {
                    team: t,
                    style: v.style,
                    input,
                });
            }
        }
        let mut setup = run::build_race_slots(self.cfg.race_type, map, slots, key);
        if let Some((slot, s)) = salt {
            setup = setup.per_horse_rng();
            let g = setup.gate_of_slot[slot];
            setup.rng_salts.as_mut().unwrap()[g] = s;
        }
        run::run_race(self.data, &self.cfg.rules, &setup)
    }

    fn with_focal(base: &[Variant], pos: usize, f: Variant) -> Vec<Variant> {
        let mut a = base.to_vec();
        a.insert(pos, f);
        a
    }

    /// Replacement of focal role `f`: best non-Runaway role other than `f` whose outfit is not on the field.
    fn replacement(
        &self,
        f: Variant,
        on_field: &HashSet<i32>,
        salt: u64,
        score: impl Fn(Variant) -> Option<f64>,
    ) -> Option<Variant> {
        best_by(
            self.variants.iter().copied().filter(|&v| {
                v != f
                    && v.style != Style::Runaway
                    && !on_field.contains(&self.cfg.roster[v.uma].card_id)
            }),
            salt,
            score,
        )
    }

    fn group_variants(&self, g: &Group) -> Result<Vec<Variant>, String> {
        g.members.iter().map(|&r| self.variant(r)).collect()
    }

    fn exclusion(&self, groups: &[Vec<Variant>]) -> HashSet<i32> {
        let mut ex: HashSet<i32> = self
            .cfg
            .roster
            .iter()
            .filter(|u| u.runaway_capable())
            .map(|u| u.card_id)
            .collect();
        for g in groups {
            for v in g {
                ex.insert(self.cfg.roster[v.uma].card_id);
            }
        }
        ex
    }

    /// P1 rows of one domain. `units[i]` is a list of roles; per block the unit's focal role is its best member there.
    /// Returns rows and per (unit, map) moments of the team-point difference.
    pub fn p1(
        &self,
        domain: &str,
        units: &[(String, Vec<Variant>)],
        exclude: &HashSet<i32>,
        threads: usize,
        w: &mut impl std::io::Write,
    ) -> std::io::Result<Vec<Vec<Moments>>> {
        self.p1_on(domain, units, exclude, threads, w, None)
    }

    /// P1 on the maps in `only` (all maps if None); blocks keep their keys, so a subset is paired with the full run.
    pub fn p1_on(
        &self,
        domain: &str,
        units: &[(String, Vec<Variant>)],
        exclude: &HashSet<i32>,
        threads: usize,
        w: &mut impl std::io::Write,
        only: Option<&HashSet<usize>>,
    ) -> std::io::Result<Vec<Vec<Moments>>> {
        let blocks = self.spec.sizes(domain).p1_blocks as usize;
        let n_maps = self.cfg.maps.len();
        let ts = self.cfg.rules.team_size;
        let dname = format!("{domain}.p1");
        let mut acc = vec![vec![Moments::default(); n_maps]; units.len()];
        ordered_parallel(
            n_maps * blocks,
            threads,
            |idx| -> Result<Vec<(usize, usize, String, f64)>, String> {
                let (m, i) = (idx / blocks, idx % blocks);
                if only.is_some_and(|o| !o.contains(&m)) {
                    return Ok(Vec::new());
                }
                let key = self.key(&dname, idx as u64);
                let mut rng = Rng::new(splitmix64(key ^ TAG_FIELD));
                let pos = rng.below(ts);
                let field = match &self.fields {
                    Some(f) => f.draw(&mut rng, Some(m), exclude, 2 * ts - 1)?,
                    None => self.field(&mut rng, exclude, 2 * ts - 1)?,
                };
                let on_field: HashSet<i32> = field
                    .iter()
                    .map(|v| self.cfg.roster[v.uma].card_id)
                    .collect();
                let salt = splitmix64(key ^ 0x5245_504C); // "REPL"
                let map = self.course(m, key);
                let mut cache: BTreeMap<Variant, Seat> = BTreeMap::new();
                let mut seat = |v: Variant| -> Seat {
                    *cache.entry(v).or_insert_with(|| {
                        let a = Self::with_focal(&field[..ts - 1], pos, v);
                        let res = self.race(&map, &a, &field[ts - 1..], key, None, None);
                        let tp = run::team_points(&res);
                        let mut s = Seat {
                            team: tp[0],
                            opp: tp[1],
                            ..Default::default()
                        };
                        for r in &res {
                            if r.team == Team::A && r.slot == pos {
                                s.ind = r.points;
                            } else if r.team == Team::A && is_back(r.style) {
                                s.ally_back += r.points;
                            } else if r.team == Team::B && is_back(r.style) {
                                s.opp_back += r.points;
                            }
                        }
                        s
                    })
                };
                let mut rows = Vec::new();
                for (ui, (name, members)) in units.iter().enumerate() {
                    let f = self.focal_on(members, salt, m).ok_or(format!(
                        "unit {name}: no member has a VALUE_1 value on map {m}"
                    ))?;
                    let a = self
                        .replacement(f, &on_field, salt, |v| {
                            self.tv(v, m).filter(|_| self.eligible(v, m))
                        })
                        .ok_or(format!("unit {name}: no replacement on map {m}"))?;
                    let (sf, sa) = (seat(f), seat(a));
                    rows.push((
                        ui,
                        m,
                        format!(
                            "{domain},{m},{},{i},{name},{},{},{},{},{},{},{},{},{},{},{},{}\n",
                            self.cfg.maps[m].course_set_id,
                            self.label(f),
                            self.label(a),
                            sf.team,
                            sa.team,
                            sf.ind,
                            sa.ind,
                            sf.ally_back,
                            sa.ally_back,
                            sf.opp_back,
                            sa.opp_back,
                            sf.opp,
                            sa.opp
                        ),
                        (sf.team - sa.team) as f64,
                    ));
                }
                Ok(rows)
            },
            |r| {
                let rows = r.map_err(std::io::Error::other)?;
                for (ui, m, line, d) in rows {
                    acc[ui][m].add(d);
                    w.write_all(line.as_bytes())?;
                }
                Ok(())
            },
        )?;
        Ok(acc)
    }

    /// Distinct weighted maps.
    fn draw_maps(&self, rng: &mut Rng, n: usize, taken: &mut Vec<usize>) -> Vec<usize> {
        let mut out = Vec::new();
        for _ in 0..n {
            let w: Vec<f64> = (0..self.cfg.maps.len())
                .map(|m| {
                    if taken.contains(&m) {
                        0.0
                    } else {
                        self.weights[m]
                    }
                })
                .collect();
            let m = rng.weighted(&w);
            taken.push(m);
            out.push(m);
        }
        out
    }

    /// P2 rows of one domain (whole-horse re-salting of the focal runner, D1 S-01).
    pub fn p2(
        &self,
        domain: &str,
        units: &[(String, Vec<Variant>)],
        exclude: &HashSet<i32>,
        threads: usize,
        w: &mut impl std::io::Write,
    ) -> std::io::Result<()> {
        let n = self.spec.sizes(domain).p2_matches as usize;
        let (ts, mr) = (self.cfg.rules.team_size, self.cfg.rules.max_races);
        let dname = format!("{domain}.p2");
        let reruns = self.spec.p2_reruns as u64;
        ordered_parallel(
            n,
            threads,
            |j| -> Result<String, String> {
                let keys: Vec<u64> = (0..mr)
                    .map(|k| self.key(&dname, (j * mr + k) as u64))
                    .collect();
                let mut rng = Rng::new(splitmix64(keys[0] ^ TAG_FIELD));
                let pos = rng.below(ts);
                let field = match &self.fields {
                    Some(f) => f.draw(&mut rng, None, exclude, 2 * ts - 1)?,
                    None => self.field(&mut rng, exclude, 2 * ts - 1)?,
                };
                let maps = self.draw_maps(&mut rng, mr, &mut Vec::new());
                let courses: Vec<CourseSpec> =
                    (0..mr).map(|k| self.course(maps[k], keys[k])).collect();
                let mb = self.match_build(&courses);
                let on_field: HashSet<i32> = field
                    .iter()
                    .map(|v| self.cfg.roster[v.uma].card_id)
                    .collect();
                let salt = splitmix64(keys[0] ^ 0x5245_504C);
                let play = |v: Variant, s: u64| {
                    let a = Self::with_focal(&field[..ts - 1], pos, v);
                    play_match(&self.cfg.rules, |k| {
                        run::team_points(&self.race(
                            &courses[k],
                            &a,
                            &field[ts - 1..],
                            keys[k],
                            Some((pos, s)),
                            mb.as_ref(),
                        ))
                    })
                };
                let mut out = String::new();
                for (name, members) in units {
                    let f = best_by(members.iter().copied(), salt, |v| self.tv_sum(v, &maps))
                        .ok_or(format!("unit {name}: no member value"))?;
                    let a = self
                        .replacement(f, &on_field, salt, |v| self.tv_sum(v, &maps))
                        .ok_or(format!("unit {name}: no replacement"))?;
                    let mut cols = Vec::new();
                    for x in [f, a] {
                        let base = play(x, 0);
                        let flips = (1..=reruns)
                            .filter(|&s| play(x, s).winner != base.winner)
                            .count();
                        cols.push(format!(
                            "{},{flips},{},{},{}",
                            base.winner.map_or("draw", |t| t.label()),
                            base.points[0],
                            base.points[1],
                            base.races_played
                        ));
                    }
                    let _ = writeln!(
                        out,
                        "{domain},{j},{name},{},{},{},{}",
                        self.label(f),
                        self.label(a),
                        cols[0],
                        cols[1]
                    );
                }
                Ok(out)
            },
            |r| w.write_all(r.map_err(std::io::Error::other)?.as_bytes()),
        )
    }

    /// Individual-point team value of a lineup on a map; `runaway` = the Runaway in the race (if any).
    fn lineup_value(&self, l: &[Variant], m: usize, runaway: Option<Variant>) -> f64 {
        l.iter()
            .map(|&v| {
                let k = runaway.is_some_and(|r| r != v) as usize;
                self.table.value(v, m, k)
            })
            .sum()
    }

    /// One P4 block: returns one row per policy in `policies`.
    #[allow(clippy::too_many_arguments)]
    fn p4_block(
        &self,
        domain: &str,
        j: usize,
        units: &[(String, Vec<Variant>)],
        policies: &[Vec<&str>],
        exclude: &HashSet<i32>,
    ) -> Result<String, String> {
        let (ts, mr) = (self.cfg.rules.team_size, self.cfg.rules.max_races);
        let dname = format!("{domain}.p4");
        let keys: Vec<u64> = (0..mr)
            .map(|k| self.key(&dname, (j * mr + k) as u64))
            .collect();
        let mut rng = Rng::new(splitmix64(keys[0] ^ TAG_FIELD));
        let pos = rng.below(ts);
        let field = match &self.fields {
            Some(f) => f.draw(&mut rng, None, exclude, 2 * ts)?,
            None => self.field(&mut rng, exclude, 2 * ts)?,
        };
        let mates = &field[..ts - 1];
        let opp0: Vec<Variant> = field[ts - 1..2 * ts - 1].to_vec();
        let bench = field[2 * ts - 1];
        let focal_first = rng.below(2) == 0;
        // Map picks: alternate sides (first side first), 4 each, within each side's limits; then the tiebreaker.
        let picks_per = self
            .cfg
            .map_rules
            .race_order
            .iter()
            .filter(|t| t.starts_with('F'))
            .count()
            + 1;
        let mut taken = Vec::new();
        let mut picks: [Vec<usize>; 2] = [Vec::new(), Vec::new()];
        for p in 0..2 * picks_per {
            let side = p % 2;
            let mine = &picks[side];
            let dirt = mine.iter().filter(|&&m| self.classes[m].1).count();
            let w: Vec<f64> = (0..self.cfg.maps.len())
                .map(|m| {
                    let (cat, is_dirt) = self.classes[m];
                    let ok = !taken.contains(&m)
                        && (!is_dirt || dirt < self.cfg.map_rules.max_dirt)
                        && mine.iter().filter(|&&x| self.classes[x].0 == cat).count()
                            < self.cfg.map_rules.max_per_distance;
                    if ok { self.weights[m] } else { 0.0 }
                })
                .collect();
            if !w.iter().any(|&x| x > 0.0) {
                return Err("P4: no legal map pick left".into());
            }
            let m = rng.weighted(&w);
            taken.push(m);
            picks[side].push(m);
        }
        let tb = self.draw_maps(&mut rng, 1, &mut taken)[0];
        // picks[0] = first side's. Focal side index:
        let (fs, os) = if focal_first { (0, 1) } else { (1, 0) };
        let all_maps: Vec<usize> = picks[0]
            .iter()
            .chain(&picks[1])
            .copied()
            .chain([tb])
            .collect();
        let on_field: HashSet<i32> = field
            .iter()
            .map(|v| self.cfg.roster[v.uma].card_id)
            .collect();
        let salt = splitmix64(keys[0] ^ 0x5245_504C);
        let mut out = String::new();
        for ((name, members), pols) in units.iter().zip(policies) {
            let f = best_by(members.iter().copied(), salt, |v| self.tv_sum(v, &all_maps))
                .ok_or(format!("unit {name}: no member value"))?;
            let a = self
                .replacement(f, &on_field, salt, |v| self.tv_sum(v, &all_maps))
                .ok_or(format!("unit {name}: no replacement"))?;
            let rw = (f.style == Style::Runaway).then_some(f);
            let team_f = Self::with_focal(mates, pos, f);
            let team_a = Self::with_focal(mates, pos, a);
            // Blind vetoes (prereg-v6): drawn from the veto key, independent of lineups, arms and policies.
            let blind = self.spec.p4_veto == P4Veto::Blind;
            let mut vr = Rng::new(splitmix64(keys[0] ^ TAG_VETO));
            let (bfv, bv0) = (
                picks[os][vr.below(picks[os].len())],
                picks[fs][vr.below(picks[fs].len())],
            );
            // Fixed focal veto (Runaway-agnostic): the opponent map best for the opponent against the A team.
            let fv = if blind {
                bfv
            } else {
                *picks[os]
                    .iter()
                    .max_by(|&&x, &&y| {
                        let g = |m| {
                            self.lineup_value(&opp0, m, None) - self.lineup_value(&team_a, m, None)
                        };
                        g(x).total_cmp(&g(y))
                    })
                    .unwrap()
            };
            let adv = |m: usize, team: &[Variant], opp: &[Variant], r: Option<Variant>| {
                self.lineup_value(team, m, r) - self.lineup_value(opp, m, r)
            };
            let pick_veto = |team: &[Variant], r: Option<Variant>| -> usize {
                *picks[fs]
                    .iter()
                    .max_by(|&&x, &&y| adv(x, team, &opp0, r).total_cmp(&adv(y, team, &opp0, r)))
                    .unwrap()
            };
            let v0 = if blind { bv0 } else { pick_veto(&team_a, None) };
            let schedule = |ov: usize| -> Vec<usize> {
                let surv = |side: usize, vetoed: usize| -> Vec<usize> {
                    picks[side]
                        .iter()
                        .copied()
                        .filter(|&m| m != vetoed)
                        .collect()
                };
                let (s_f, s_o) = (surv(fs, ov), surv(os, fv));
                let (first, second) = if focal_first { (s_f, s_o) } else { (s_o, s_f) };
                let mut v = Vec::new();
                for t in &self.cfg.map_rules.race_order {
                    if t == "TB" {
                        v.push(tb);
                    } else if let Some((side, k)) = draftsim::parse_order_token(t) {
                        let l = if side == Side::First { &first } else { &second };
                        if let Some(&m) = l.get(k) {
                            v.push(m);
                        }
                    }
                }
                v
            };
            let sched0 = schedule(v0);
            let opp_val = |l: &[Variant]| -> f64 {
                sched0.iter().map(|&m| self.lineup_value(l, m, rw)).sum()
            };
            for &pol in pols {
                let (mut opp, mut veto, mut action) = (opp0.clone(), v0, "none".to_string());
                match pol {
                    "none" => {}
                    "alt_veto" if blind => {
                        return Err("alt_veto is not available with p4_veto = blind".into());
                    }
                    "alt_veto" => {
                        let v = pick_veto(&team_f, rw);
                        if v != v0 {
                            veto = v;
                            action = format!("veto:{}", self.cfg.maps[v].course_set_id);
                        }
                    }
                    "bench_swap" => {
                        let base = opp_val(&opp0);
                        let mut best: Option<(usize, f64)> = None;
                        for s in 0..ts {
                            let mut l = opp0.clone();
                            l[s] = bench;
                            let x = opp_val(&l);
                            if x > base + 1e-12 && best.is_none_or(|(_, bx)| x > bx + 1e-12) {
                                best = Some((s, x));
                            }
                        }
                        if let Some((s, _)) = best {
                            action =
                                format!("bench:{}->{}", self.label(opp0[s]), self.label(bench));
                            opp[s] = bench;
                        }
                    }
                    "role_swap" => {
                        let base = opp_val(&opp0);
                        let mut best: Option<(usize, Style, f64)> = None;
                        for s in 0..ts {
                            for st in self.styles(opp0[s].uma) {
                                if st == opp0[s].style {
                                    continue;
                                }
                                let mut l = opp0.clone();
                                l[s] = Variant {
                                    uma: opp0[s].uma,
                                    style: st,
                                };
                                let x = opp_val(&l);
                                if x > base + 1e-12 && best.is_none_or(|(_, _, bx)| x > bx + 1e-12)
                                {
                                    best = Some((s, st, x));
                                }
                            }
                        }
                        if let Some((s, st, _)) = best {
                            action = format!("role:{}->{}", self.label(opp0[s]), st.name());
                            opp[s] = Variant {
                                uma: opp0[s].uma,
                                style: st,
                            };
                        }
                    }
                    p => return Err(format!("unknown counter policy {p}")),
                }
                let sched = schedule(veto);
                let courses: Vec<CourseSpec> = sched
                    .iter()
                    .enumerate()
                    .map(|(k, &m)| self.course(m, keys[k]))
                    .collect();
                let mb = self.match_build(&courses);
                let run_traj = |team: &[Variant]| -> Vec<[i32; 2]> {
                    courses
                        .iter()
                        .enumerate()
                        .map(|(k, c)| {
                            run::team_points(&self.race(c, team, &opp, keys[k], None, mb.as_ref()))
                        })
                        .collect()
                };
                let (pf, pa) = (run_traj(&team_f), run_traj(&team_a));
                let win = |p: &[[i32; 2]]| {
                    let o = play_match(&self.cfg.rules, |k| p[k]);
                    (o.winner.map_or("draw", |t| t.label()), o.races_played)
                };
                let sum = |p: &[[i32; 2]], t: usize| p.iter().map(|x| x[t]).sum::<i32>();
                let (wf, rf) = win(&pf);
                let (wa, ra) = win(&pa);
                let _ = writeln!(
                    out,
                    "{domain},{j},{name},{pol},{action},{},{},{},{},{},{},{},{wf},{rf},{wa},{ra}",
                    (action != "none") as u8,
                    self.label(f),
                    self.label(a),
                    sum(&pf, 0),
                    sum(&pa, 0),
                    sum(&pf, 1),
                    sum(&pa, 1),
                );
            }
        }
        Ok(out)
    }

    /// P4 rows of one domain; returns per (unit, policy) moments of the per-race residual (focal - replacement team
    /// points over the scheduled races, divided by their count) and of focal-team points with the focal role.
    pub fn p4(
        &self,
        domain: &str,
        units: &[(String, Vec<Variant>)],
        policies: &[Vec<&str>],
        exclude: &HashSet<i32>,
        threads: usize,
        w: &mut impl std::io::Write,
    ) -> std::io::Result<Vec<Vec<(Moments, Moments, Moments)>>> {
        let n = self.spec.sizes(domain).p4_matches as usize;
        let mut acc: Vec<Vec<(Moments, Moments, Moments)>> = policies
            .iter()
            .map(|p| vec![(Moments::default(), Moments::default(), Moments::default()); p.len()])
            .collect();
        let mr = self.cfg.rules.max_races as f64;
        ordered_parallel(
            n,
            threads,
            |j| self.p4_block(domain, j, units, policies, exclude),
            |r| {
                let s = r.map_err(std::io::Error::other)?;
                for line in s.lines() {
                    let c: Vec<&str> = line.split(',').collect();
                    let ui = units.iter().position(|u| u.0 == c[2]).unwrap();
                    let pi = policies[ui].iter().position(|p| *p == c[3]).unwrap();
                    let (pf, pa): (f64, f64) = (c[8].parse().unwrap(), c[9].parse().unwrap());
                    acc[ui][pi].0.add((pf - pa) / mr);
                    acc[ui][pi].1.add(pf / mr);
                    acc[ui][pi].2.add(c[5].parse::<f64>().unwrap());
                }
                w.write_all(s.as_bytes())
            },
        )?;
        Ok(acc)
    }

    /// P3 rows: every greedy pre-ban decision of `p3_drafts` drafts, re-evaluated with each group's roles disabled.
    pub fn p3(
        &self,
        groups: &[Vec<Variant>],
        p3_table: &ValueTable,
        threads: usize,
        w: &mut impl std::io::Write,
    ) -> std::io::Result<()> {
        let spec = self.spec;
        let arm = match &spec.p3_arm {
            Some(n) => self.cfg.arms.iter().find(|a| &a.name == n).unwrap(),
            None => &self.cfg.arms[self.arm_idx],
        };
        let format = self
            .cfg
            .formats
            .iter()
            .find(|f| f.name == spec.format)
            .unwrap();
        let pol = self.cfg.policy(&spec.policy);
        ordered_parallel(
            spec.p3_drafts as usize,
            threads,
            |d| -> Result<String, String> {
                let ctx = Ctx {
                    cfg: self.cfg,
                    arm,
                    format,
                    table: p3_table,
                    map_table: p3_table,
                    salt: splitmix64(self.key("MAIN.p3", d as u64) ^ TAG_P3),
                    ablate: groups,
                };
                let mut rng = Rng::new(self.key("MAIN.p3", d as u64));
                let st = draftsim::run_draft(&ctx, self.data, [pol, pol], &mut rng)?;
                let mut out = String::new();
                for (step, u, alts) in &st.p3 {
                    let card = self.cfg.roster[*u].card_id;
                    let _ = write!(out, "{d},{step},{card}");
                    for a in alts {
                        let ac = a.map(|x| self.cfg.roster[x].card_id);
                        let _ = write!(
                            out,
                            ",{},{}",
                            ac.map_or("none".into(), |c| c.to_string()),
                            (ac != Some(card)) as u8
                        );
                    }
                    out.push('\n');
                }
                Ok(out)
            },
            |r| w.write_all(r.map_err(std::io::Error::other)?.as_bytes()),
        )
    }

    /// Comparator shortlist per group: top shortlist_factor x k distinct outfits by weighted VALUE_1 team value.
    pub fn shortlist(&self, table: &ValueTable) -> Vec<(String, Vec<Variant>)> {
        let k = self.k() * self.spec.shortlist_factor;
        let val = |v: Variant| -> Option<f64> {
            let (mut s, mut w) = (0.0, 0.0);
            for m in 0..self.cfg.maps.len() {
                if self.weights[m] > 0.0 {
                    s += self.weights[m] * table.team_value(v, m, 0)?;
                    w += self.weights[m];
                }
            }
            Some(s / w)
        };
        let mut out = Vec::new();
        for (name, style) in [
            ("front", Some(Style::Front)),
            ("pace", Some(Style::Pace)),
            ("late", Some(Style::Late)),
            ("end", Some(Style::End)),
            ("overall", None),
        ] {
            let mut c: Vec<(f64, u64, Variant)> = self
                .variants
                .iter()
                .copied()
                .filter(|v| v.style != Style::Runaway && style.is_none_or(|s| v.style == s))
                .filter_map(|v| val(v).map(|x| (x, tie_key(0x5348_4F52, vkey(v)), v)))
                .collect();
            c.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
            let mut seen = HashSet::new();
            let mut m = Vec::new();
            for (_, _, v) in c {
                if m.len() < k && seen.insert(self.cfg.roster[v.uma].card_id) {
                    m.push(v);
                }
            }
            out.push((name.to_string(), m));
        }
        out
    }

    /// Weighted mean over maps of per-map means.
    pub fn weighted(&self, per_map: &[Moments]) -> f64 {
        let (mut s, mut w) = (0.0, 0.0);
        for (m, x) in per_map.iter().enumerate() {
            if self.weights[m] > 0.0 && x.n > 0 {
                s += self.weights[m] * x.mean();
                w += self.weights[m];
            }
        }
        s / w
    }

    pub fn runaway_group(&self) -> Group {
        Group {
            name: "runaway".into(),
            members: self
                .variants
                .iter()
                .filter(|v| v.style == Style::Runaway)
                .map(|&v| self.role(v))
                .collect(),
        }
    }
}

pub const P1_HEADER: &str = "domain,map,course_set_id,block,unit,focal,replacement,team_f,team_r,ind_f,ind_r,allyback_f,allyback_r,oppback_f,oppback_r,opp_f,opp_r";
pub const P2_HEADER: &str = "domain,block,unit,focal,replacement,winner0_f,flips_f,pts_a_f,pts_b_f,races_f,winner0_r,flips_r,pts_a_r,pts_b_r,races_r";
pub const P4_HEADER: &str = "domain,block,unit,policy,action,modified,focal,replacement,pts_f,pts_r,opp_pts_f,opp_pts_r,winner_f,races_f,winner_r,races_r";

fn csv_writer(
    out: &Path,
    name: &str,
    prov: &Provenance,
    header: &str,
) -> std::io::Result<std::io::BufWriter<std::fs::File>> {
    let mut w = std::io::BufWriter::new(std::fs::File::create(out.join(format!("{name}.tmp")))?);
    w.write_all(prov.header().as_bytes())?;
    writeln!(w, "{header}")?;
    Ok(w)
}

fn finish(out: &Path, name: &str, w: std::io::BufWriter<std::fs::File>) -> std::io::Result<()> {
    let f = w.into_inner().map_err(|e| e.into_error())?;
    f.sync_all()?;
    drop(f);
    run::rename_retry(&out.join(format!("{name}.tmp")), &out.join(name))
}

fn io(e: impl ToString) -> std::io::Error {
    std::io::Error::other(e.to_string())
}

/// Most races a stage can run (for the smoke cap).
pub fn plan(cfg: &DraftConfig, stage: &str) -> u64 {
    let Some(st) = &cfg.study else { return 0 };
    let ru = cfg.roster.iter().filter(|u| u.runaway_capable()).count() as u64;
    let k = st.k.map_or(ru, |k| k as u64);
    let groups = 6u64;
    let maps = cfg.maps.len() as u64;
    let mr = cfg.rules.max_races as u64;
    let short_units = ru + 5 * st.shortlist_factor as u64 * k; // Runaway roles + shortlists (upper bound)
    let p3_extra = st.p3_arm.as_ref().is_some_and(|p| *p != st.arm) as u64;
    let value = (cfg.value_table.replicates as u64 + p3_extra)
        * maps
        * cfg.value_table.races_per_map as u64;
    let dom = |d: &str, units: u64, pols: u64, p2: bool| {
        let s = st.sizes(d);
        maps * s.p1_blocks as u64 * 2 * units
            + if p2 {
                s.p2_matches as u64 * groups * 2 * (st.p2_reruns as u64 + 1) * mr
            } else {
                0
            }
            + s.p4_matches as u64 * groups * pols * 2 * mr
    };
    let select = dom(
        "CAL_SELECT",
        short_units,
        st.counter_menu().len() as u64,
        false,
    );
    let confirm = dom("CAL_CONFIRM", groups, 2, true);
    let main = dom("MAIN", groups, 2, true);
    match stage {
        "value" => value,
        "select" => select,
        "confirm" => confirm,
        "main" => main,
        _ => value + select + confirm + main,
    }
}

/// Runs one stage into `out` (see the module docs).
pub fn run_stage(
    cfg: &DraftConfig,
    data: &GameData,
    prov: &Provenance,
    out: &Path,
    threads: usize,
    stage: &str,
) -> std::io::Result<()> {
    let spec = cfg
        .study
        .as_ref()
        .ok_or_else(|| io("config has no study block"))?;
    let arm_idx = cfg.arms.iter().position(|a| a.name == spec.arm).unwrap();
    std::fs::create_dir_all(out)?;
    let hp = out.join(STUDY_HEADER_FILE);
    let header = prov.header();
    match std::fs::read_to_string(&hp) {
        Ok(old) if old != header => {
            return Err(io(format!(
                "{} differs from this run (binary, data or config changed); use a new --out",
                hp.display()
            )));
        }
        Ok(_) => {}
        Err(_) => std::fs::write(&hp, &header)?,
    }
    if stage == "all" {
        for s in ["value", "select", "confirm", "main"] {
            run_stage(cfg, data, prov, out, threads, s)?;
        }
        return Ok(());
    }
    if stage == "value" {
        for rep in 0..cfg.value_table.replicates {
            let name = format!("value_rep{rep}.json");
            if out.join(&name).exists() {
                return Err(io(format!("{name} exists; value stage already done")));
            }
            let t = draftsim::build_value_table_rep(cfg, data, arm_idx, threads, rep);
            let mut w = csv_writer(
                out,
                &format!("value_rep{rep}.csv"),
                prov,
                "uma,card_id,style,map,course_set_id,other_runaways,n,mean_points,sd_points,mean_team_points,sd_team_points",
            )?;
            for (i, v) in t.variants.iter().enumerate() {
                for (m, map) in cfg.maps.iter().enumerate() {
                    for kk in 0..draftsim::K_BUCKETS {
                        let (n, mi, si) = t.ind_cell(i, m, kk);
                        if n == 0 {
                            continue;
                        }
                        let (_, mt, st) = t.team_cell(i, m, kk);
                        writeln!(
                            w,
                            "{},{},{},{},{},{kk},{n},{mi:.6},{si:.6},{mt:.6},{st:.6}",
                            cfg.roster[v.uma].name.replace(',', ";"),
                            cfg.roster[v.uma].card_id,
                            v.style.name(),
                            map.name,
                            map.course_set_id
                        )?;
                    }
                }
            }
            finish(out, &format!("value_rep{rep}.csv"), w)?;
            let tmp = out.join(format!("{name}.tmp"));
            std::fs::write(&tmp, serde_json::to_vec(&t).map_err(io)?)?;
            run::rename_retry(&tmp, &out.join(&name))?;
            println!("value: replicate {rep}, {} races", t.races);
        }
        if let Some(p) = spec.p3_arm.as_ref().filter(|p| **p != spec.arm) {
            let ai = cfg.arms.iter().position(|a| &a.name == p).unwrap();
            let t = draftsim::build_value_table_rep(cfg, data, ai, threads, 0);
            let tmp = out.join("value_p3.json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(&t).map_err(io)?)?;
            run::rename_retry(&tmp, &out.join("value_p3.json"))?;
            println!("value: P3 arm {p}, {} races", t.races);
        }
        return Ok(());
    }
    let load = |rep: u32| -> std::io::Result<ValueTable> {
        let p = out.join(format!("value_rep{rep}.json"));
        let b = std::fs::read(&p)
            .map_err(|e| io(format!("{}: {e} (run --stage value first)", p.display())))?;
        serde_json::from_slice(&b).map_err(io)
    };
    let table = load(0)?;
    let s = Study::new(cfg, data, &table).map_err(io)?;
    match stage {
        "select" => select(&s, cfg, prov, out, threads, &load),
        "confirm" | "main" => {
            let sel: Selection = serde_json::from_slice(
                &std::fs::read(out.join("selection.json"))
                    .map_err(|e| io(format!("selection.json: {e} (run --stage select first)")))?,
            )
            .map_err(io)?;
            evaluate(
                &s,
                prov,
                out,
                threads,
                if stage == "confirm" {
                    "CAL_CONFIRM"
                } else {
                    "MAIN"
                },
                &sel,
            )
        }
        "p3team" => p3_team(&s, prov, out, threads),
        "p3retained" => p3_retained(&s, prov, out, threads),
        x => Err(io(format!(
            "unknown stage {x} (value, select, confirm, main, all, p3team, p3retained)"
        ))),
    }
}

/// Retained-outfit P3 sensitivity (prereg-v6, red-team RT-B-13): every Runaway outfit keeps another role when its
/// Runaway role is masked, but a comparator mask can remove an outfit entirely (its only role). This reruns the MAIN
/// P3 drafts, on the same keys and tables, with each group's mask restricted to members whose outfit keeps at least
/// one unmasked role in the P3 arm, into p3_main_retained.csv (paired with p3_main.csv). Dropped members and groups
/// left with no member are listed in p3_retained_report.txt; an empty mask ablates nothing (changed = 0).
fn p3_retained(s: &Study, prov: &Provenance, out: &Path, threads: usize) -> std::io::Result<()> {
    if out.join("p3_main_retained.csv").exists() {
        return Err(io("p3_main_retained.csv exists; stage already done"));
    }
    if s.spec.p3_drafts == 0 {
        return Err(io("study.p3_drafts is 0"));
    }
    let sel: Selection = serde_json::from_slice(
        &std::fs::read(out.join("selection.json"))
            .map_err(|e| io(format!("selection.json: {e} (run --stage select first)")))?,
    )
    .map_err(io)?;
    let arm = match &s.spec.p3_arm {
        Some(n) => s.cfg.arms.iter().find(|a| &a.name == n).unwrap(),
        None => &s.cfg.arms[s.arm_idx],
    };
    let full: Vec<Vec<Variant>> = sel
        .groups
        .iter()
        .map(|g| s.group_variants(g))
        .collect::<Result<_, _>>()
        .map_err(io)?;
    let mut report = String::new();
    let gv: Vec<Vec<Variant>> = sel
        .groups
        .iter()
        .zip(&full)
        .map(|(g, mask)| {
            let kept: Vec<Variant> = mask
                .iter()
                .copied()
                .filter(|v| {
                    s.cfg.roster[v.uma]
                        .styles(arm.runaway_ban)
                        .into_iter()
                        .any(|st| {
                            !mask.contains(&Variant {
                                uma: v.uma,
                                style: st,
                            })
                        })
                })
                .collect();
            for v in mask.iter().filter(|v| !kept.contains(v)) {
                let _ = writeln!(
                    report,
                    "group {}: dropped {} (outfit has no other role)",
                    g.name,
                    s.label(*v)
                );
            }
            if kept.is_empty() {
                let _ = writeln!(
                    report,
                    "group {}: no retained member; ablates nothing",
                    g.name
                );
            }
            kept
        })
        .collect();
    if report.is_empty() {
        report.push_str("every member keeps another role; masks unchanged\n");
    }
    std::fs::write(
        out.join("p3_retained_report.txt"),
        format!("{}{report}", prov.header()),
    )?;
    let mut h = String::from("draft,step,pre_ban");
    for g in &sel.groups {
        let _ = write!(h, ",ablated_{0},changed_{0}", g.name);
    }
    let p3_table: Option<ValueTable> = match s.spec.p3_arm.as_ref().filter(|p| **p != s.spec.arm) {
        Some(_) => {
            Some(serde_json::from_slice(&std::fs::read(out.join("value_p3.json"))?).map_err(io)?)
        }
        None => None,
    };
    let mut w = csv_writer(out, "p3_main_retained.csv", prov, &h)?;
    s.p3(&gv, p3_table.as_ref().unwrap_or(s.table), threads, &mut w)?;
    finish(out, "p3_main_retained.csv", w)?;
    println!("MAIN: P3 with retained-outfit masks done");
    Ok(())
}

/// DESIGN §6.14 (Sean's review point 7): the MAIN P3 drafts again with the team-points drafter
/// (`value_basis: team`), on the same MAIN.p3 keys and value tables, into p3_main_team.csv (paired with p3_main.csv).
fn p3_team(s: &Study, prov: &Provenance, out: &Path, threads: usize) -> std::io::Result<()> {
    if out.join("p3_main_team.csv").exists() {
        return Err(io("p3_main_team.csv exists; stage already done"));
    }
    if s.spec.p3_drafts == 0 {
        return Err(io("study.p3_drafts is 0"));
    }
    let sel: Selection = serde_json::from_slice(
        &std::fs::read(out.join("selection.json"))
            .map_err(|e| io(format!("selection.json: {e} (run --stage select first)")))?,
    )
    .map_err(io)?;
    let mut cfg2 = s.cfg.clone();
    cfg2.value_basis = draftsim::ValueBasis::Team;
    let s2 = Study::new(&cfg2, s.data, s.table).map_err(io)?;
    let gv: Vec<Vec<Variant>> = sel
        .groups
        .iter()
        .map(|g| s2.group_variants(g))
        .collect::<Result<_, _>>()
        .map_err(io)?;
    let mut h = String::from("draft,step,pre_ban");
    for g in &sel.groups {
        let _ = write!(h, ",ablated_{0},changed_{0}", g.name);
    }
    let p3_table: Option<ValueTable> = match s2.spec.p3_arm.as_ref().filter(|p| **p != s2.spec.arm)
    {
        Some(_) => {
            Some(serde_json::from_slice(&std::fs::read(out.join("value_p3.json"))?).map_err(io)?)
        }
        None => None,
    };
    let mut w = csv_writer(out, "p3_main_team.csv", prov, &h)?;
    s2.p3(&gv, p3_table.as_ref().unwrap_or(s2.table), threads, &mut w)?;
    finish(out, "p3_main_team.csv", w)?;
    println!("MAIN: P3 with the team-points drafter done");
    Ok(())
}

fn select(
    s: &Study,
    cfg: &DraftConfig,
    prov: &Provenance,
    out: &Path,
    threads: usize,
    load: &dyn Fn(u32) -> std::io::Result<ValueTable>,
) -> std::io::Result<()> {
    if out.join("selection.json").exists() {
        return Err(io("selection.json exists; select stage already done"));
    }
    let k = s.k();
    let short = s.shortlist(s.table);
    // Units: every Runaway role and every shortlisted role, each alone.
    let mut roles: Vec<Variant> = s
        .variants
        .iter()
        .copied()
        .filter(|v| v.style == Style::Runaway)
        .collect();
    for (_, m) in &short {
        for &v in m {
            if !roles.contains(&v) {
                roles.push(v);
            }
        }
    }
    let units: Vec<(String, Vec<Variant>)> = roles.iter().map(|&v| (s.label(v), vec![v])).collect();
    let ex = s.exclusion(&short.iter().map(|x| x.1.clone()).collect::<Vec<_>>());
    let mut w = csv_writer(out, "p1_cal_select.csv", prov, P1_HEADER)?;
    let acc = s.p1("CAL_SELECT", &units, &ex, threads, &mut w)?;
    finish(out, "p1_cal_select.csv", w)?;
    let est: BTreeMap<Variant, f64> = roles
        .iter()
        .zip(&acc)
        .map(|(&v, a)| (v, s.weighted(a)))
        .collect();
    let mut report = String::new();
    let _ = writeln!(
        report,
        "k = {k}, shortlist {} per group",
        k * s.spec.shortlist_factor
    );
    let mut groups = vec![s.runaway_group()];
    for (name, m) in &short {
        let mut c: Vec<Variant> = m.clone();
        c.sort_by(|a, b| {
            est[b]
                .total_cmp(&est[a])
                .then(tie_key(0x4752_4F55, vkey(*b)).cmp(&tie_key(0x4752_4F55, vkey(*a))))
        });
        let members: Vec<RoleId> = c.iter().take(k).map(|&v| s.role(v)).collect();
        let _ = writeln!(
            report,
            "group {name}: {}",
            c.iter()
                .map(|&v| format!("{}={:.4}", s.label(v), est[&v]))
                .collect::<Vec<_>>()
                .join(" ")
        );
        groups.push(Group {
            name: name.clone(),
            members,
        });
    }
    // VALUE_2 stability: the shortlist from the independent table (report only).
    if cfg.value_table.replicates >= 2 {
        let t2 = load(1)?;
        let s2 = s.shortlist(&t2);
        for ((name, a), (_, b)) in short.iter().zip(&s2) {
            let sa: BTreeSet<_> = a.iter().collect();
            let common = b.iter().filter(|v| sa.contains(v)).count();
            let _ = writeln!(
                report,
                "VALUE_2 shortlist overlap {name}: {common}/{}",
                a.len()
            );
        }
    }
    // Counter selection on CAL_SELECT (D1 S-12): every policy for every group; c* = argmin residual, ties by lower
    // focal points, then fewer modified blocks (share of blocks the policy changed), then menu order.
    let gv: Vec<Vec<Variant>> = groups
        .iter()
        .map(|g| s.group_variants(g))
        .collect::<Result<_, _>>()
        .map_err(io)?;
    let ex = s.exclusion(&gv);
    let gunits: Vec<(String, Vec<Variant>)> = groups
        .iter()
        .zip(&gv)
        .map(|(g, v)| (g.name.clone(), v.clone()))
        .collect();
    let menu = s.spec.counter_menu();
    let pols: Vec<Vec<&str>> = gunits.iter().map(|_| menu.clone()).collect();
    let mut w = csv_writer(out, "p4_cal_select.csv", prov, P4_HEADER)?;
    let acc = s.p4("CAL_SELECT", &gunits, &pols, &ex, threads, &mut w)?;
    finish(out, "p4_cal_select.csv", w)?;
    let mut counters = Vec::new();
    for (g, a) in groups.iter().zip(&acc) {
        let best = (0..menu.len())
            .filter(|&i| a[i].0.n > 0)
            .min_by(|&x, &y| {
                a[x].0
                    .mean()
                    .total_cmp(&a[y].0.mean())
                    .then(a[x].1.mean().total_cmp(&a[y].1.mean()))
                    .then(a[x].2.mean().total_cmp(&a[y].2.mean()))
                    .then(x.cmp(&y))
            })
            .unwrap_or(0);
        let _ = writeln!(
            report,
            "counter {}: {} (residuals {})",
            g.name,
            menu[best],
            (0..menu.len())
                .map(|i| format!("{}={:.4}", menu[i], a[i].0.mean()))
                .collect::<Vec<_>>()
                .join(" ")
        );
        counters.push(menu[best].to_string());
    }
    std::fs::write(
        out.join("select_report.txt"),
        format!("{}{report}", prov.header()),
    )?;
    let sel = Selection {
        k,
        groups,
        counters,
    };
    let tmp = out.join("selection.json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&sel).map_err(io)?)?;
    run::rename_retry(&tmp, &out.join("selection.json"))?;
    print!("{report}");
    Ok(())
}

fn evaluate(
    s: &Study,
    prov: &Provenance,
    out: &Path,
    threads: usize,
    domain: &str,
    sel: &Selection,
) -> std::io::Result<()> {
    let tag = domain.to_ascii_lowercase();
    if out.join(format!("p1_{tag}.csv")).exists() {
        return Err(io(format!("p1_{tag}.csv exists; stage already done")));
    }
    let gv: Vec<Vec<Variant>> = sel
        .groups
        .iter()
        .map(|g| s.group_variants(g))
        .collect::<Result<_, _>>()
        .map_err(io)?;
    let ex = s.exclusion(&gv);
    let units: Vec<(String, Vec<Variant>)> = sel
        .groups
        .iter()
        .zip(&gv)
        .map(|(g, v)| (g.name.clone(), v.clone()))
        .collect();
    let mut w = csv_writer(out, &format!("p1_{tag}.csv"), prov, P1_HEADER)?;
    s.p1(domain, &units, &ex, threads, &mut w)?;
    finish(out, &format!("p1_{tag}.csv"), w)?;
    if domain == "MAIN" && !s.spec.recovery_off_courses.is_empty() {
        let norec = draftsim::without_recovery(s.data);
        let s2 = Study::new(s.cfg, &norec, s.table).map_err(io)?;
        let only: HashSet<usize> = s
            .cfg
            .maps
            .iter()
            .enumerate()
            .filter(|(_, m)| s.spec.recovery_off_courses.contains(&m.course_set_id))
            .map(|(i, _)| i)
            .collect();
        let mut w = csv_writer(out, "p1_main_norec.csv", prov, P1_HEADER)?;
        s2.p1_on(domain, &units, &ex, threads, &mut w, Some(&only))?;
        finish(out, "p1_main_norec.csv", w)?;
        println!("MAIN: recovery-off P1 on {} courses", only.len());
    }
    if domain == "MAIN" && s.spec.own_skills_off {
        let mut cfg2 = s.cfg.clone();
        if let Some(e) = cfg2.stat_override.as_mut().and_then(|o| o.equal.as_mut()) {
            e.own_off = true;
        }
        let s2 = Study::new(&cfg2, s.data, s.table).map_err(io)?;
        let mut w = csv_writer(out, "p1_main_ownoff.csv", prov, P1_HEADER)?;
        s2.p1_on(domain, &units, &ex, threads, &mut w, None)?;
        finish(out, "p1_main_ownoff.csv", w)?;
        println!("MAIN: own-skills-off P1 on {} maps", s.cfg.maps.len());
    }
    let mut w = csv_writer(out, &format!("p2_{tag}.csv"), prov, P2_HEADER)?;
    s.p2(domain, &units, &ex, threads, &mut w)?;
    finish(out, &format!("p2_{tag}.csv"), w)?;
    let pols: Vec<Vec<&str>> = sel
        .counters
        .iter()
        .map(|c| {
            if c == "none" {
                vec!["none"]
            } else {
                vec!["none", c.as_str()]
            }
        })
        .collect();
    let mut w = csv_writer(out, &format!("p4_{tag}.csv"), prov, P4_HEADER)?;
    s.p4(domain, &units, &pols, &ex, threads, &mut w)?;
    finish(out, &format!("p4_{tag}.csv"), w)?;
    if domain == "MAIN" && s.spec.p3_drafts > 0 {
        let mut h = String::from("draft,step,pre_ban");
        for g in &sel.groups {
            let _ = write!(h, ",ablated_{0},changed_{0}", g.name);
        }
        let p3_table: Option<ValueTable> =
            match s.spec.p3_arm.as_ref().filter(|p| **p != s.spec.arm) {
                Some(_) => Some(
                    serde_json::from_slice(&std::fs::read(out.join("value_p3.json"))?)
                        .map_err(io)?,
                ),
                None => None,
            };
        let mut w = csv_writer(out, "p3_main.csv", prov, &h)?;
        s.p3(&gv, p3_table.as_ref().unwrap_or(s.table), threads, &mut w)?;
        finish(out, "p3_main.csv", w)?;
    }
    println!("{domain}: done");
    Ok(())
}
