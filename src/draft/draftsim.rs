//! Full draft sim: tiebreaker, map picks and vetoes, Uma bans, snake picks, vetoes, final picks, a 5-of-6 lineup with
//! one build per Uma for the whole match, then the match itself.
//!
//! Rules that public sources don't pin down (ban count and order, final-pick order, map-pick order and limits, race
//! order) are config (`DraftRules`, `MapRules`) with defaults marked in docs/draft5v5.md. Drafters are policies:
//! `random` (uniform over legal moves, the no-strategy baseline) and `greedy` (values from a calibration table of
//! simulated races, see `ValueTable`), with map strategies `random`, `pro_runaway` and `anti_runaway`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::data::GameData;
use crate::draft::config::{Arm, Build, CourseSpec, SkillSpec, SpotStruggleEntry, Style};
use crate::draft::experiment::{Moments, Provenance, RUNNER_COLUMNS};
use crate::draft::rules::{Rules, Team, play_match};
use crate::draft::run::{self, RunnerResult, SlotSpec, splitmix64};

pub const TAG_VALUE: u64 = 0x5641_4C55; // "VALU"
pub const TAG_DRAFT: u64 = 0x4452_4654; // "DRFT"
pub const TAG_DRAFT_RACE: u64 = 0x4452_5243; // "DRRC"
pub const TAG_COIN: u64 = 0x434F_494E; // "COIN"
pub const TAG_COND: u64 = 0x434F_4E44; // "COND"
pub const TAG_TIE: u64 = 0x5449_4542; // "TIEB"

/// Small deterministic RNG for draft decisions (SplitMix64 stream).
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        splitmix64(self.0)
    }
    /// Uniform in 0..n (n > 0).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    pub fn pick<T: Copy>(&mut self, v: &[T]) -> Option<T> {
        (!v.is_empty()).then(|| v[self.below(v.len())])
    }
    /// Index drawn with probability proportional to `w` (some weight > 0).
    pub fn weighted(&mut self, w: &[f64]) -> usize {
        let total: f64 = w.iter().sum();
        let x = (self.next() >> 11) as f64 / (1u64 << 53) as f64 * total;
        let mut acc = 0.0;
        for (i, &wi) in w.iter().enumerate() {
            acc += wi;
            if x < acc && wi > 0.0 {
                return i;
            }
        }
        w.iter().rposition(|&wi| wi > 0.0).unwrap()
    }
}

/// One trained build of an Uma (stats are raw, as in `HorseInput`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UmaStats {
    pub speed: i32,
    pub stamina: i32,
    pub pow: i32,
    pub guts: i32,
    pub wiz: i32,
    /// [short, mile, middle, long], grades 1 (G) ..= 8 (S).
    pub proper_distance: [i32; 4],
    /// [nige, senko, sashi, oikomi].
    pub proper_running_style: [i32; 4],
    /// [turf, dirt].
    pub proper_ground: [i32; 2],
    #[serde(default)]
    pub skills: Vec<SkillSpec>,
    /// prereg-v6 (red-team RT-B-02): the build's distance and surface grades are the outfit's game base grades
    /// (tools/build_roles.py, roles imputed from another outfit's logs), raised on each map by the config's
    /// `aptitude_rule` (the equal-build spark rule). Logged own-outfit builds keep their trained grades (false).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub spark: bool,
}

/// One equal build per runner for a whole match (prereg-v6): the anchor is the first scheduled map, in race order, of
/// the schedule's most common distance category (the longer category on a tie); `courses` are all scheduled maps.
#[derive(Clone, Debug)]
pub struct MatchBuild {
    pub anchor: CourseSpec,
    pub courses: Vec<i32>,
}

impl MatchBuild {
    pub fn new(data: &GameData, schedule: &[CourseSpec]) -> Option<MatchBuild> {
        let cats: Vec<usize> = schedule.iter().map(|c| map_class(data, c).0).collect();
        let best = (0..4)
            .rev()
            .max_by_key(|&k| (cats.iter().filter(|&&c| c == k).count(), k))?;
        let i = cats.iter().position(|&c| c == best)?;
        Some(MatchBuild {
            anchor: schedule[i].clone(),
            courses: schedule.iter().map(|c| c.course_set_id).collect(),
        })
    }
}

/// Per-map spark rule for `spark` builds (prereg-v6): same semantics as `StatOverride::raise_aptitude_from`,
/// `aptitude_budget` and `aptitude_order`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AptitudeRule {
    pub raise_aptitude_from: i32,
    #[serde(default)]
    pub aptitude_budget: Option<i32>,
    #[serde(default)]
    pub aptitude_order: AptitudeOrder,
}

/// A draftable Uma with one build per style it can run. A `runaway` build makes it Runaway-capable.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RosterUma {
    pub name: String,
    pub chara_id: i32,
    pub card_id: i32,
    pub builds: BTreeMap<Style, UmaStats>,
}

impl RosterUma {
    pub fn runaway_capable(&self) -> bool {
        self.builds.contains_key(&Style::Runaway)
    }

    /// Styles it may run in an arm. Under the Runaway ban a Runaway-only Uma runs its Runaway build as a Front
    /// (the skill is banned, the Uma is not).
    pub fn styles(&self, runaway_ban: bool) -> Vec<Style> {
        let mut v: Vec<Style> = self
            .builds
            .keys()
            .copied()
            .filter(|&s| !(runaway_ban && s == Style::Runaway))
            .collect();
        if v.is_empty() && runaway_ban && self.runaway_capable() {
            v.push(Style::Front);
        }
        v
    }

    fn stats(&self, style: Style) -> &UmaStats {
        self.builds
            .get(&style)
            .or_else(|| self.builds.get(&Style::Runaway))
            .expect("style checked by styles()")
    }

    /// Engine input on a course, with the standardized stat line when `ovr` is set (keyed by the style the runner
    /// actually runs: a banned Runaway runs the Front line).
    pub fn horse_input_on(
        &self,
        style: Style,
        motivation: i32,
        runaway_skill: bool,
        ovr: Option<&StatOverride>,
        rule: Option<&AptitudeRule>,
        data: &GameData,
        map: &CourseSpec,
    ) -> crate::api::HorseInput {
        self.horse_input_fixed(style, motivation, runaway_skill, ovr, rule, data, map, None)
    }

    /// As `horse_input_on`, but with an equal-build override and `fixed = Some(match)` the runner keeps one build for
    /// the whole match (prereg-v6, Sean 2026-12-19): kit, aptitudes and spark raise of the match's anchor map, and the
    /// most stamina any scheduled map needs for the style.
    #[allow(clippy::too_many_arguments)]
    pub fn horse_input_fixed(
        &self,
        style: Style,
        motivation: i32,
        runaway_skill: bool,
        ovr: Option<&StatOverride>,
        rule: Option<&AptitudeRule>,
        data: &GameData,
        map: &CourseSpec,
        fixed: Option<&MatchBuild>,
    ) -> crate::api::HorseInput {
        let fixed = fixed.filter(|_| ovr.is_some_and(|o| o.equal.is_some()));
        let map = fixed.map_or(map, |f| &f.anchor);
        match ovr {
            None => match rule {
                Some(r) if self.stats(style).spark => {
                    let key = if self.builds.contains_key(&style) {
                        style
                    } else {
                        Style::Runaway
                    };
                    let mut u = self.clone();
                    let b = u.builds.get_mut(&key).expect("style checked by styles()");
                    let (cat, dirt) = map_class(data, map);
                    let (d, g) = raise_aptitudes(
                        b.proper_distance[cat],
                        b.proper_ground[dirt as usize],
                        r.raise_aptitude_from,
                        r.aptitude_budget,
                        r.aptitude_order,
                    );
                    b.proper_distance[cat] = d;
                    b.proper_ground[dirt as usize] = g;
                    u.horse_input(style, motivation, runaway_skill)
                }
                _ => self.horse_input(style, motivation, runaway_skill),
            },
            Some(o) => {
                let run_style = if style == Style::Runaway && !runaway_skill {
                    Style::Front
                } else {
                    style
                };
                let (sp, mut sta, pw, gu, wi) = o
                    .line(run_style, map.course_set_id)
                    .expect("stat_override checked by validate()");
                let own = o
                    .card_lines
                    .get(&self.card_id)
                    .and_then(|c| c.get(&map.course_set_id)?.get(&run_style).copied());
                if let Some(f) = fixed.filter(|_| o.lines.is_none() && own.is_none()) {
                    for &c in &f.courses {
                        sta = sta.max(
                            o.line(run_style, c)
                                .expect("stat_override checked by validate()")
                                .1,
                        );
                    }
                }
                let (sp, sta, pw, gu, wi) =
                    own.map_or((sp, sta, pw, gu, wi), |x| (x[0], x[1], x[2], x[3], x[4]));
                let mut u = self.clone();
                let key = if u.builds.contains_key(&style) {
                    style
                } else {
                    Style::Runaway
                };
                let b = u.builds.get_mut(&key).expect("style checked by styles()");
                b.speed = sp;
                b.stamina = sta;
                b.pow = pw;
                b.guts = gu;
                b.wiz = wi;
                if let Some(e) = &o.equal {
                    let (apt, kit) = e
                        .lookup(map.course_set_id, u.card_id, key)
                        .expect("equal kits checked by validate()");
                    b.proper_distance = apt.distance;
                    b.proper_ground = apt.ground;
                    b.proper_running_style = apt.style.map(|g| (g + e.style_raise).min(APTITUDE_A));
                    b.skills = kit
                        .iter()
                        .map(|&[id, level]| crate::draft::config::SkillSpec { id, level })
                        .collect();
                }
                if let Some(total) = o.aptitude_total {
                    let (cat, dirt) = map_class(data, map);
                    let si = run_style.engine_running_style() as usize - 1;
                    if let Some(e) = &o.equal {
                        // style_raise is replaced: start from the base grade.
                        b.proper_running_style = e.aptitudes[&u.card_id].style;
                    }
                    let g = raise_total(
                        [
                            b.proper_distance[cat],
                            b.proper_ground[dirt as usize],
                            b.proper_running_style[si],
                        ],
                        total,
                    );
                    b.proper_distance[cat] = g[0];
                    b.proper_ground[dirt as usize] = g[1];
                    b.proper_running_style[si] = g[2];
                } else if let Some(from) = o.raise_aptitude_from {
                    let (cat, dirt) = map_class(data, map);
                    let (d, g) = raise_aptitudes(
                        b.proper_distance[cat],
                        b.proper_ground[dirt as usize],
                        from,
                        o.aptitude_budget,
                        o.aptitude_order,
                    );
                    b.proper_distance[cat] = d;
                    b.proper_ground[dirt as usize] = g;
                }
                u.horse_input(style, motivation, runaway_skill)
            }
        }
    }

    /// Engine input. Without `runaway_skill` (the ban) a Runaway runs as a Front: same build, no Runaway skill.
    pub fn horse_input(
        &self,
        style: Style,
        motivation: i32,
        runaway_skill: bool,
    ) -> crate::api::HorseInput {
        let s = self.stats(style);
        let style = if style == Style::Runaway && !runaway_skill {
            Style::Front
        } else {
            style
        };
        let mut skills = s.skills.clone();
        if style != Style::Runaway || !runaway_skill {
            skills.retain(|k| k.id != crate::draft::config::RUNAWAY_SKILL_ID);
        }
        let b = Build {
            chara_id: self.chara_id,
            card_id: self.card_id,
            speed: s.speed,
            stamina: s.stamina,
            stamina_by_course: Default::default(),
            pow: s.pow,
            guts: s.guts,
            wiz: s.wiz,
            motivation,
            proper_distance: s.proper_distance,
            proper_running_style: s.proper_running_style,
            proper_ground: s.proper_ground,
            skills,
        };
        b.horse_input(style, "")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    First,
    Second,
}

impl Side {
    pub fn index(self) -> usize {
        self as usize
    }
    pub fn other(self) -> Side {
        match self {
            Side::First => Side::Second,
            Side::Second => Side::First,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    PickMap,
    /// Remove one of the other side's map picks.
    VetoMap,
    /// Remove an Uma from the pool for both sides.
    BanUma,
    PickUma,
    /// Remove one of the other side's Uma picks (it can't be picked again).
    VetoUma,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub side: Side,
    pub action: Action,
}

fn steps(spec: &[(Side, Action)]) -> Vec<Step> {
    spec.iter()
        .map(|&(side, action)| Step { side, action })
        .collect()
}

/// The draft order after the pre-bans (those come from `Format`). Defaults: uma.guide's snake (1-2-2-2-2-1), one
/// veto each, two final picks each; the final-pick order and the map-pick order are assumptions (docs/draft5v5.md).
/// "First" = Team 1 in Uma Drafter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DraftRules {
    pub map_steps: Vec<Step>,
    pub uma_steps: Vec<Step>,
}

impl Default for DraftRules {
    fn default() -> DraftRules {
        use Action::*;
        use Side::*;
        let map_steps = steps(&[
            (First, PickMap),
            (Second, PickMap),
            (First, PickMap),
            (Second, PickMap),
            (First, PickMap),
            (Second, PickMap),
            (First, PickMap),
            (Second, PickMap),
            (First, VetoMap),
            (Second, VetoMap),
        ]);
        let uma_steps = steps(&[
            (First, PickUma),
            (Second, PickUma),
            (Second, PickUma),
            (First, PickUma),
            (First, PickUma),
            (Second, PickUma),
            (Second, PickUma),
            (First, PickUma),
            (First, PickUma),
            (Second, PickUma),
            (First, VetoUma),
            (Second, VetoUma),
            (Second, PickUma),
            (First, PickUma),
            (First, PickUma),
            (Second, PickUma),
        ]);
        DraftRules {
            map_steps,
            uma_steps,
        }
    }
}

/// Pre-ban order, as Uma Drafter's settings name them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BanOrder {
    /// 1-2-1-2...
    AlternateT1First,
    /// 2-1-2-1... (default ranked setting with 2 pre-bans)
    AlternateT2First,
    /// 1-2-2-1-1-2...
    SnakeT1First,
    /// 2-1-1-2-2-1...
    SnakeT2First,
}

/// A draft format arm: pre-bans per team and their order (Uma vetoes and picks follow `DraftRules`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Format {
    pub name: String,
    pub prebans_per_team: usize,
    pub preban_order: BanOrder,
}

impl Format {
    pub fn ban_steps(&self) -> Vec<Step> {
        let n = 2 * self.prebans_per_team;
        let (starter, snake) = match self.preban_order {
            BanOrder::AlternateT1First => (Side::First, false),
            BanOrder::AlternateT2First => (Side::Second, false),
            BanOrder::SnakeT1First => (Side::First, true),
            BanOrder::SnakeT2First => (Side::Second, true),
        };
        (0..n)
            .map(|i| {
                let starter_turn = if snake {
                    (i + 1) / 2 % 2 == 0
                } else {
                    i % 2 == 0
                };
                Step {
                    side: if starter_turn {
                        starter
                    } else {
                        starter.other()
                    },
                    action: Action::BanUma,
                }
            })
            .collect()
    }
}

fn default_formats() -> Vec<Format> {
    vec![
        Format {
            name: "2ban".into(),
            prebans_per_team: 2,
            preban_order: BanOrder::AlternateT2First,
        },
        Format {
            name: "3ban".into(),
            prebans_per_team: 3,
            preban_order: BanOrder::SnakeT2First,
        },
    ]
}

/// Season 3 goddess blessings (one per match, drawn from `DraftConfig::goddesses`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Goddess {
    None,
    /// Godolphin Barb: every race Sunny and Firm.
    Barb,
    /// Darley Arabian: raises the tiebreaker's own category for each side (see `ArabianRule`).
    Arabian,
    /// Byerley Turk: three tiebreaker candidates, each side bans one blind, the tiebreaker is drawn from the rest.
    Turk,
}

fn default_goddesses() -> Vec<Goddess> {
    vec![Goddess::Barb, Goddess::Arabian, Goddess::Turk]
}

/// Map-pick limits and the race order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct MapRules {
    /// Per side, over its own picks.
    pub max_dirt: usize,
    /// Per side and distance category (short / mile / middle / long), over its own picks.
    pub max_per_distance: usize,
    /// Race order: "F1".."F3" = the first side's surviving picks in pick order, "S1".. the second's, "TB" the
    /// tiebreaker.
    pub race_order: Vec<String>,
    /// How Darley Arabian raises the limits (A5-11).
    pub arabian: ArabianRule,
}

/// Darley Arabian's extra allowance. The Drafter client (Codex API audit, 2026-12-15) raises only the tiebreaker's own
/// category: a Dirt tiebreaker gives Dirt cap +1 and no distance change, a turf one +1 to its distance category. The
/// other readings stay as sensitivity switches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArabianRule {
    /// +1 to the tiebreaker's distance category, Dirt or turf.
    DistanceOnly,
    /// +1 to the tiebreaker's distance category, and +1 Dirt when it is Dirt.
    DistanceAndDirt,
    /// +1 Dirt instead when the tiebreaker is Dirt, else +1 to its distance category (the Drafter client's rule).
    #[default]
    DirtInsteadOfDistance,
}

/// Tiebreaker draw weights per map: Dirt sprints (Dirt, <= 1400 m) excluded or not, other Dirt maps `dirt_weight`,
/// turf 1.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TiebreakerWeights {
    pub exclude_dirt_sprint: bool,
    pub dirt_weight: f64,
}

impl Default for TiebreakerWeights {
    fn default() -> Self {
        TiebreakerWeights {
            exclude_dirt_sprint: true,
            dirt_weight: 0.5,
        }
    }
}

impl TiebreakerWeights {
    pub fn weight(&self, (cat, dirt): (usize, bool)) -> f64 {
        match (dirt, cat) {
            (false, _) => 1.0,
            (true, 0) if self.exclude_dirt_sprint => 0.0,
            (true, _) => self.dirt_weight,
        }
    }
}

/// What the greedy drafter ranks by (Sean's review point 7, 2026-12-18; DESIGN §6.14).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueBasis {
    /// The Uma's own points per race (4/2/1 for its own finish): the prereg-v1 drafter.
    #[default]
    Individual,
    /// Its team's points per race with the Uma on the team, so effects on teammates and opponents count.
    Team,
}

impl ValueBasis {
    fn is_individual(&self) -> bool {
        *self == ValueBasis::Individual
    }
}

/// How the pro/anti-Runaway map policies score a map's Runaway edge (A6b S-28).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapEdge {
    /// Best Runaway variant minus the best non-Runaway variant (symmetric).
    #[default]
    BestVsBest,
    /// Best Runaway variant minus the mean non-Runaway variant (sensitivity).
    BestVsMean,
}

/// Who gets first pick (A5 / Sean 2026-12-15: a coin flip at the start; Team 1 always picks first).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FirstSide {
    /// Seeded coin flip per (matchup, match), the same in every arm and format.
    #[default]
    CoinFlip,
    /// Policies alternate first side every match (variance reduction; not the game).
    Alternate,
}

/// One (season, weather, ground) draw for a map in a match, with a weight.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionRow {
    pub season: i32,
    pub weather: i32,
    pub ground_condition: i32,
    pub weight: f64,
}

impl Default for MapRules {
    fn default() -> MapRules {
        MapRules {
            max_dirt: 3,
            max_per_distance: 2,
            race_order: ["F1", "S1", "F2", "S2", "F3", "S3", "TB"]
                .map(String::from)
                .to_vec(),
            arabian: ArabianRule::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UmaPolicy {
    Random,
    Greedy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapPolicy {
    Random,
    /// Pick the maps where the best Runaway gains most over the average non-Runaway; veto the reverse.
    ProRunaway,
    AntiRunaway,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub name: String,
    pub uma: UmaPolicy,
    pub map: MapPolicy,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Matchup {
    pub a: String,
    pub b: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValueTableSpec {
    /// Calibration races per map (random fields of distinct Umas).
    pub races_per_map: u32,
    /// A (variant, map, Runaway-count) cell needs this many samples before the greedy drafter trusts it over the
    /// (variant, map) mean.
    #[serde(default = "min_cell")]
    pub min_cell: u64,
    /// A6b S-27 targeted design: when set, each map's races are built so every feasible (variant, other-Runaway
    /// count) cell reaches this many appearances; `races_per_map` is then the cap. Unset: random fields (legacy).
    #[serde(default)]
    pub focal_per_stratum: Option<u64>,
    /// Independent tables built on disjoint seeds (A6b: a replicate table). Default 1.
    #[serde(default = "one")]
    pub replicates: u32,
    /// Which replicate drives the policies (the others evaluate them out of sample). Default 0.
    #[serde(default)]
    pub policy_replicate: u32,
    /// Draw season, weather and ground from `conditions` for every calibration race. Default: the maps' own
    /// conditions (spring, sunny, firm in the study configs up to prereg-v9), which favours spring-only skills.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub draw_conditions: bool,
}

fn one() -> u32 {
    1
}

fn min_cell() -> u64 {
    8
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftConfig {
    pub label: String,
    pub data_label: String,
    #[serde(default)]
    pub era_date: Option<String>,
    #[serde(default)]
    pub rules: Rules,
    #[serde(default = "room_match")]
    pub race_type: i32,
    pub base_seed: u64,
    /// First engine-seed index (A6b S-29); see `Config::seed_offset`.
    #[serde(default)]
    pub seed_offset: u64,
    #[serde(default)]
    pub spot_struggle_entry: SpotStruggleEntry,
    /// 1 (worst) ..= 5 (Great). Author: Great.
    #[serde(default = "great")]
    pub motivation: i32,
    /// The map pool (the tiebreaker is drawn from it too).
    pub maps: Vec<CourseSpec>,
    #[serde(default)]
    pub map_rules: MapRules,
    #[serde(default)]
    pub draft: DraftRules,
    /// Draft-format arms, crossed with `arms`. Default: 2 pre-bans (2-1-2-1) and 3 pre-bans (2-1-1-2-2-1).
    #[serde(default = "default_formats")]
    pub formats: Vec<Format>,
    /// Goddesses drawn uniformly per match. Default: Barb, Arabian, Turk (the blessing is on in ranked).
    #[serde(default = "default_goddesses")]
    pub goddesses: Vec<Goddess>,
    pub roster: Vec<RosterUma>,
    pub arms: Vec<Arm>,
    pub policies: Vec<Policy>,
    pub matchups: Vec<Matchup>,
    /// Matches per (arm, matchup).
    pub matches: u32,
    pub value_table: ValueTableSpec,
    #[serde(default)]
    pub first_side: FirstSide,
    /// Each map's (season, weather, ground) per match is drawn from these rows by weight, keyed by (match, map) so it
    /// is the same in every arm and format. Empty: every map keeps its configured conditions.
    #[serde(default)]
    pub conditions: Vec<ConditionRow>,
    /// Map preferences (pro/anti-Runaway map policies) come from one reference table for every arm (A5-05):
    /// `common` = the first arm without the ban. `own_arm` = each arm's own table (adaptive; report apart).
    #[serde(default)]
    pub map_reference: MapReference,
    /// Runaway edge used by map policies (A6b S-28).
    #[serde(default)]
    pub map_edge: MapEdge,
    /// Greedy drafter values: individual (default, prereg-v1) or team points (DESIGN §6.14).
    #[serde(default, skip_serializing_if = "ValueBasis::is_individual")]
    pub value_basis: ValueBasis,
    /// Tiebreaker draw weights. Default: the Drafter client's (Codex API audit 2026-12-15) excludeDirtSprint=true,
    /// dirtWeight=0.5. The server's history balancing is not modelled. Uniform: `{"exclude_dirt_sprint": false,
    /// "dirt_weight": 1.0}`.
    #[serde(default)]
    pub tiebreaker_weights: TiebreakerWeights,
    /// Label written into every draft output: no player ownership model (A5-04).
    #[serde(default = "unrestricted")]
    pub roster_model: String,
    /// D1 study stages (`draft5v5 study`): comparator groups, P1-P4 and their seed domains. Unset: a plain draft run.
    #[serde(default)]
    pub study: Option<crate::draft::study::StudySpec>,
    /// Standardized-stats arm (secondary, Sean 2026-12-16): every build runs one stat line per style, with stamina per
    /// (course, style) from `draft5v5 std-stamina`. Aptitudes and skills stay as logged. Unset: logged stats.
    #[serde(default)]
    pub stat_override: Option<StatOverride>,
    /// Spark rule for roster builds marked `spark` (prereg-v6). Unset: every build runs its listed grades.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aptitude_rule: Option<AptitudeRule>,
    /// Next-version tools: build tuning, pick scores, lobby types and drafted-field weights (`src/draft/next.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<crate::draft::next::NextSpec>,
}

/// One stat line per style; stamina per course and style (solved so that `target_share` of skill-less runners of
/// that style reach full spurt without running out of HP, so recovery skills are not needed to spurt).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatOverride {
    pub label: String,
    /// [speed, pow, guts, wiz] per style.
    pub stats: BTreeMap<Style, [i32; 4]>,
    /// course_set_id -> style -> stamina. Empty until `std-stamina` fills it; runs refuse an empty table.
    #[serde(default)]
    pub stamina: BTreeMap<i32, BTreeMap<Style, i32>>,
    /// If set (grade 1 G .. 8 S), on each map the role's aptitude for that map's distance category and surface is set
    /// to A when it is at least this grade: lower grades rise to A (players spark them up) and S drops to A, so no
    /// role gets an S bonus (Sean, 2026-12-16). Grades below the threshold stay as logged.
    #[serde(default)]
    pub raise_aptitude_from: Option<i32>,
    /// Spark budget: grades of raise toward A per map, summed over distance and surface (None = unlimited). S still
    /// counts as A and costs nothing.
    #[serde(default)]
    pub aptitude_budget: Option<i32>,
    /// How a budget too small for both raises is spent.
    #[serde(default)]
    pub aptitude_order: AptitudeOrder,
    pub solver: StdSolver,
    /// Tuned builds (`draft5v5 tune`): course_set_id -> style -> [speed, stamina, pow, guts, wiz], a complete line of
    /// one fixed total. Replaces `stats` and `stamina`; a match build runs its anchor map's line as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<BTreeMap<i32, BTreeMap<Style, [i32; 5]>>>,
    /// Outfits with a stat line of their own: card_id -> course -> style -> line. Everyone else runs the style's line.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub card_lines: BTreeMap<i32, BTreeMap<i32, BTreeMap<Style, [i32; 5]>>>,
    /// Realistic raises (Sean, 2026-12-24): distance, surface and style share this many grades of raise per map, the
    /// aptitude closest to A first. Replaces `equal.style_raise`, `raise_aptitude_from` and `aptitude_budget`. Outfits
    /// that need more than this to reach A in all three are not eligible picks on that map (`DraftConfig::eligible`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aptitude_total: Option<i32>,
    /// Equal-build arm (Sean, 2026-12-17; tools/build_equal_kits.py): game base aptitudes and one skill kit per
    /// (map, outfit, style). Unset: logged aptitudes and skills.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equal: Option<EqualKits>,
}

/// Base aptitudes of an outfit (names.json card row): grades 1 (G) ..= 8 (S).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaseAptitudes {
    pub distance: [i32; 4],
    pub style: [i32; 4],
    pub ground: [i32; 2],
}

/// Equal-build kits. `kit` / `kit_own_off` map course -> card -> style -> index into `kits` ([skill id, level]
/// lists). Distance and surface start from the base grades and then follow `raise_aptitude_from`; style is the base
/// grade raised by `style_raise`, never past A (an S base counts as A, like distance and surface).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EqualKits {
    pub label: String,
    pub style_raise: i32,
    pub aptitudes: BTreeMap<i32, BaseAptitudes>,
    pub kits: Vec<Vec<[i32; 2]>>,
    pub kit: BTreeMap<i32, BTreeMap<i32, BTreeMap<Style, usize>>>,
    pub kit_own_off: BTreeMap<i32, BTreeMap<i32, BTreeMap<Style, usize>>>,
    /// Use `kit_own_off` (the own-skills-off P1 check); set by the study, never read from a config.
    #[serde(skip)]
    pub own_off: bool,
}

impl EqualKits {
    pub fn lookup(
        &self,
        course: i32,
        card: i32,
        style: Style,
    ) -> Option<(&BaseAptitudes, &[[i32; 2]])> {
        let t = if self.own_off {
            &self.kit_own_off
        } else {
            &self.kit
        };
        let i = *t.get(&course)?.get(&card)?.get(&style)?;
        Some((self.aptitudes.get(&card)?, self.kits.get(i)?.as_slice()))
    }

    fn validate(&self, cfg: &DraftConfig) -> Result<(), String> {
        if !(0..=APTITUDE_A).contains(&self.style_raise) {
            return Err("stat_override.equal.style_raise must be 0 ..= 7".into());
        }
        for own_off in [false, true] {
            let e = EqualKits {
                own_off,
                ..self.clone()
            };
            for m in &cfg.maps {
                for u in &cfg.roster {
                    for s in u.builds.keys() {
                        if e.lookup(m.course_set_id, u.card_id, *s).is_none() {
                            return Err(format!(
                                "stat_override.equal: no {} kit for {} {} {}",
                                if own_off { "own-off" } else { "main" },
                                m.course_set_id,
                                u.card_id,
                                s.name()
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Order in which a limited spark budget raises a map's distance and surface aptitudes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AptitudeOrder {
    /// The aptitude closer to A is raised fully first (distance on a tie), the other gets what is left.
    #[default]
    CloserFirst,
    /// One grade at a time to whichever aptitude is further from A (distance on a tie).
    Even,
}

/// Map aptitudes in the standardized arm (Sean, 2026-12-16): grades at or above `from` count toward A (S becomes A at
/// no cost); raises below A share `budget` grades. Grades below `from` stay. Returns (distance, surface).
pub fn raise_aptitudes(
    dist: i32,
    surf: i32,
    from: i32,
    budget: Option<i32>,
    order: AptitudeOrder,
) -> (i32, i32) {
    let mut v = [dist.min(APTITUDE_A), surf.min(APTITUDE_A)];
    let orig = [dist, surf];
    for i in 0..2 {
        if orig[i] < from {
            v[i] = orig[i];
        }
    }
    let need = |v: &[i32; 2], i: usize| {
        if orig[i] >= from {
            APTITUDE_A - v[i]
        } else {
            0
        }
    };
    let mut left = budget.unwrap_or(i32::MAX);
    match order {
        AptitudeOrder::CloserFirst => {
            let first = if need(&v, 1) < need(&v, 0) { 1 } else { 0 };
            for i in [first, 1 - first] {
                let r = need(&v, i).min(left);
                v[i] += r;
                left -= r;
            }
        }
        AptitudeOrder::Even => {
            while left > 0 && (need(&v, 0) > 0 || need(&v, 1) > 0) {
                let i = if need(&v, 1) > need(&v, 0) { 1 } else { 0 };
                v[i] += 1;
                left -= 1;
            }
        }
    }
    (v[0], v[1])
}

/// Most grades one aptitude can gain before a career starts (10+ stars; Sean's chart, 2026-12-23).
pub const MAX_SINGLE_RAISE: i32 = 4;

/// Grades short of A over [distance, surface, style]; S counts as A.
pub fn raise_need(g: [i32; 3]) -> i32 {
    g.iter().map(|&x| (APTITUDE_A - x).max(0)).sum()
}

/// Spends `total` grades on [distance, surface, style] toward A, the aptitude closest to A first (ties: style, then
/// distance, then surface), at most `MAX_SINGLE_RAISE` on one. S becomes A at no cost.
pub fn raise_total(g: [i32; 3], total: i32) -> [i32; 3] {
    let mut v = g.map(|x| x.min(APTITUDE_A));
    let mut order = [2usize, 0, 1];
    order.sort_by_key(|&i| APTITUDE_A - v[i]);
    let mut left = total;
    for i in order {
        let r = (APTITUDE_A - v[i]).min(MAX_SINGLE_RAISE).min(left);
        v[i] += r;
        left -= r;
    }
    v
}

/// Aptitude grade A (1 G .. 8 S).
pub const APTITUDE_A: i32 = 7;

/// Stamina solver for the standardized arm: per (course, style), the lowest stamina on `min..=max` by `step` at which
/// `target_share` of the tested style's runners reach full spurt with HP left, in a 10-runner field (Runaway 1,
/// Front 2, Pace 3, Late 2, End 2) of skill-less probe Umas (Runaways keep only the Runaway skill), every other
/// runner at `others_stamina`. `reps` races per candidate on a dedicated seed domain (`std_stamina`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StdSolver {
    pub reps: u32,
    pub target_share: f64,
    pub min: i32,
    pub max: i32,
    pub step: i32,
    pub others_stamina: i32,
}

impl StatOverride {
    /// (speed, stamina, pow, guts, wiz) for `style` on course `course_set_id`.
    pub fn line(&self, style: Style, course_set_id: i32) -> Option<(i32, i32, i32, i32, i32)> {
        if let Some(l) = &self.lines {
            let x = l.get(&course_set_id)?.get(&style)?;
            return Some((x[0], x[1], x[2], x[3], x[4]));
        }
        let st = self.stats.get(&style)?;
        let sta = *self.stamina.get(&course_set_id)?.get(&style)?;
        Some((st[0], sta, st[1], st[2], st[3]))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MapReference {
    #[default]
    Common,
    OwnArm,
}

fn unrestricted() -> String {
    "unrestricted roster (every player owns every Uma and build; no ownership model)".into()
}

fn room_match() -> i32 {
    8
}
fn great() -> i32 {
    5
}

impl DraftConfig {
    pub fn from_json(s: &str) -> Result<DraftConfig, String> {
        let c: DraftConfig = serde_json::from_str(s).map_err(|e| format!("draft config: {e}"))?;
        c.validate()?;
        Ok(c)
    }

    /// Whether the outfit reaches A in the map's distance and surface and in the style within the realistic raise limit
    /// (`stat_override.aptitude_total`) and the +4 cap on one aptitude. Always true without that limit.
    pub fn eligible(&self, data: &GameData, uma: usize, style: Style, map: &CourseSpec) -> bool {
        let Some(o) = &self.stat_override else {
            return true;
        };
        let (Some(total), Some(e)) = (o.aptitude_total, &o.equal) else {
            return true;
        };
        let a = &e.aptitudes[&self.roster[uma].card_id];
        let (cat, dirt) = map_class(data, map);
        let g = [
            a.distance[cat],
            a.ground[dirt as usize],
            a.style[style.engine_running_style() as usize - 1],
        ];
        raise_need(g) <= total && g.iter().all(|&x| APTITUDE_A - x <= MAX_SINGLE_RAISE)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.rules.validate()?;
        if let Some(n) = &self.next {
            n.validate(self)?;
        }
        if let Some(o) = &self.stat_override {
            if o.aptitude_total.is_some_and(|t| t < 0)
                || (o.aptitude_total.is_some() && o.equal.is_none())
            {
                return Err(
                    "stat_override.aptitude_total needs equal builds and must be >= 0".into(),
                );
            }
            if let Some(l) = &o.lines {
                for m in &self.maps {
                    for s in Style::ALL {
                        if l.get(&m.course_set_id).and_then(|x| x.get(&s)).is_none() {
                            return Err(format!(
                                "stat_override.lines: no line for {} {}",
                                m.course_set_id,
                                s.name()
                            ));
                        }
                    }
                }
            }
            let sv = &o.solver;
            if sv.reps == 0
                || !(sv.target_share > 0.0 && sv.target_share <= 1.0)
                || sv.step <= 0
                || sv.min > sv.max
            {
                return Err("stat_override.solver: bad reps, target_share or grid".into());
            }
            if let Some(g) = o.raise_aptitude_from {
                if !(1..=APTITUDE_A).contains(&g) {
                    return Err(
                        "stat_override.raise_aptitude_from: grade must be 1 (G) ..= 7 (A)".into(),
                    );
                }
            }
            if let Some(e) = &o.equal {
                e.validate(self)?;
            }
            if o.aptitude_budget.is_some_and(|b| b < 0) {
                return Err("stat_override.aptitude_budget must be >= 0".into());
            }
            for s in Style::ALL {
                if !o.stats.contains_key(&s) {
                    return Err(format!("stat_override: no stat line for {}", s.name()));
                }
            }
            if !o.stamina.is_empty() {
                for m in &self.maps {
                    for s in Style::ALL {
                        if o.stamina
                            .get(&m.course_set_id)
                            .and_then(|x| x.get(&s))
                            .is_none()
                        {
                            return Err(format!(
                                "stat_override.stamina: no value for {} {}",
                                m.course_set_id,
                                s.name()
                            ));
                        }
                    }
                }
            }
        }
        let vt = &self.value_table;
        if vt.replicates == 0 || vt.policy_replicate >= vt.replicates {
            return Err(
                "value_table: need replicates >= 1 and policy_replicate < replicates".into(),
            );
        }
        if vt.draw_conditions && self.conditions.is_empty() {
            return Err("value_table.draw_conditions needs a conditions table".into());
        }
        if vt.focal_per_stratum == Some(0) {
            return Err("value_table.focal_per_stratum must be >= 1".into());
        }
        if !(1..=5).contains(&self.motivation) {
            return Err("motivation must be 1..=5".into());
        }
        let mut names = std::collections::HashSet::new();
        for u in &self.roster {
            if !names.insert(&u.name) {
                return Err(format!("duplicate roster name {:?}", u.name));
            }
            if u.builds.is_empty() {
                return Err(format!("{}: no builds", u.name));
            }
            for (s, b) in &u.builds {
                let has = b
                    .skills
                    .iter()
                    .any(|k| k.id == crate::draft::config::RUNAWAY_SKILL_ID);
                if *s != Style::Runaway && has {
                    return Err(format!(
                        "{}: {} build holds the Runaway skill",
                        u.name,
                        s.name()
                    ));
                }
            }
        }
        // Uniqueness is per outfit (card_id): the Drafter treats each outfit as its own Uma (author 2026-12-15).
        let mut cards = std::collections::HashSet::new();
        for u in &self.roster {
            if !cards.insert(u.card_id) {
                return Err(format!(
                    "{}: card_id {} appears twice in the roster",
                    u.name, u.card_id
                ));
            }
        }
        let distinct = cards.len();
        let picks: [usize; 2] = [Side::First, Side::Second].map(|s| {
            self.draft
                .uma_steps
                .iter()
                .filter(|x| x.side == s && x.action == Action::PickUma)
                .count()
        });
        let vetoes: [usize; 2] = [Side::First, Side::Second].map(|s| {
            self.draft
                .uma_steps
                .iter()
                .filter(|x| x.side == s && x.action == Action::VetoUma)
                .count()
        });
        if self
            .draft
            .uma_steps
            .iter()
            .any(|x| x.action == Action::BanUma)
        {
            return Err("draft.uma_steps holds bans; pre-bans come from formats".into());
        }
        if self.formats.is_empty() || self.goddesses.is_empty() {
            return Err("need at least one format and one goddess (\"none\" is allowed)".into());
        }
        let bans = 2 * self
            .formats
            .iter()
            .map(|f| f.prebans_per_team)
            .max()
            .unwrap_or(0);
        for k in 0..2 {
            // Side k keeps its picks minus the other side's vetoes.
            if picks[k] < vetoes[1 - k] + self.rules.team_size {
                return Err(format!(
                    "draft leaves a side fewer than {} Umas",
                    self.rules.team_size
                ));
            }
        }
        if distinct < bans + picks[0] + picks[1] {
            return Err(format!(
                "roster has {distinct} outfits, the draft uses up to {}",
                bans + picks[0] + picks[1]
            ));
        }
        let tw = self.tiebreaker_weights.dirt_weight;
        if !(tw.is_finite() && tw >= 0.0) {
            return Err(format!(
                "tiebreaker_weights.dirt_weight must be finite and >= 0, got {tw}"
            ));
        }
        let mut ids = std::collections::HashSet::new();
        for m in &self.maps {
            if !ids.insert(m.course_set_id) {
                return Err(format!(
                    "duplicate map course_set_id {} ({:?})",
                    m.course_set_id, m.name
                ));
            }
        }
        // Every map pick plus the tiebreaker must be distinct (A5-14).
        let need = self
            .draft
            .map_steps
            .iter()
            .filter(|x| x.action == Action::PickMap)
            .count()
            + 1;
        if self.maps.len() < need {
            return Err(format!(
                "map pool has {} maps, the draft needs at least {need} distinct ones",
                self.maps.len()
            ));
        }
        for m in &self.maps {
            crate::draft::config::check_csv_safe(&m.name)?;
        }
        for u in &self.roster {
            crate::draft::config::check_csv_safe(&u.name)?;
        }
        for p in &self.policies {
            crate::draft::config::check_csv_safe(&p.name)?;
        }
        for a in &self.arms {
            crate::draft::config::check_csv_safe(&a.name)?;
        }
        crate::draft::config::check_csv_safe(&self.label)?;
        if self.conditions.iter().any(|c| !(c.weight > 0.0)) {
            return Err("conditions: every weight must be > 0".into());
        }
        let mut mn = std::collections::HashSet::new();
        for m in &self.maps {
            if !mn.insert(&m.name) {
                return Err(format!("duplicate map name {:?}", m.name));
            }
        }
        for t in &self.map_rules.race_order {
            if t != "TB" && parse_order_token(t).is_none() {
                return Err(format!("bad race_order token {t:?}"));
            }
        }
        if self.map_rules.race_order.len() < self.rules.max_races {
            return Err("race_order shorter than max_races".into());
        }
        let pn: std::collections::HashSet<_> = self.policies.iter().map(|p| &p.name).collect();
        for m in &self.matchups {
            if !pn.contains(&m.a) || !pn.contains(&m.b) {
                return Err(format!("matchup names unknown policy: {} vs {}", m.a, m.b));
            }
        }
        if self.arms.is_empty() || self.matchups.is_empty() {
            return Err("need arms and matchups".into());
        }
        if let Some(st) = &self.study {
            st.validate(self)?;
        }
        Ok(())
    }

    pub(crate) fn policy(&self, name: &str) -> &Policy {
        self.policies.iter().find(|p| p.name == name).unwrap()
    }
}

pub(crate) fn parse_order_token(t: &str) -> Option<(Side, usize)> {
    let side = match t.as_bytes().first()? {
        b'F' => Side::First,
        b'S' => Side::Second,
        _ => return None,
    };
    let k: usize = t[1..].parse().ok()?;
    (k >= 1).then_some((side, k - 1))
}

/// Distance category 0..=3 (short / mile / middle / long) and dirt flag of a map, from the course set.
pub fn map_class(data: &GameData, c: &CourseSpec) -> (usize, bool) {
    let cs = &data.master.race_course_set[&c.course_set_id];
    let cat = if cs.distance <= 1400 {
        0
    } else if cs.distance <= 1800 {
        1
    } else if cs.distance <= 2400 {
        2
    } else {
        3
    };
    (cat, cs.ground == 2)
}

/// An (Uma, style) the arm allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Variant {
    pub uma: usize,
    pub style: Style,
}

/// Other runners in a race: Runaway counts 0..=9 are kept apart (A5-06).
pub const K_BUCKETS: usize = 10;

/// Mean team points per race of each variant on each map, by how many *other* Runaways ran (0..=9), from races between
/// random distinct Umas in random allowed styles.
#[derive(Debug, Serialize, Deserialize)]
pub struct ValueTable {
    pub variants: Vec<Variant>,
    /// [variant][map][k]
    cells: Vec<Vec<[Moments; K_BUCKETS]>>,
    /// Same layout: the variant's whole team's points per race (D1 S-02: replacement ranking uses team points).
    #[serde(default)]
    team_cells: Vec<Vec<[Moments; K_BUCKETS]>>,
    min_cell: u64,
    /// Calibration races actually run (a targeted table stops early once every feasible cell is full).
    #[serde(default)]
    pub races: u64,
    /// Lookups answered by: exact cell, pooled k >= 3 cells, the (variant, map) mean, the 0.7 default.
    #[serde(skip)]
    pub sources: [[std::sync::atomic::AtomicU64; 4]; K_BUCKETS],
}

impl ValueTable {
    fn index(&self, v: Variant) -> Option<usize> {
        self.variants.iter().position(|&x| x == v)
    }

    /// Estimate for `v` on `map` with `k` other Runaways: the exact cell when it has `min_cell` samples; for k >= 3 the
    /// pooled k' >= 3 cells; then the (variant, map) mean; then 0.7. Each answer's source is counted.
    pub fn value(&self, v: Variant, map: usize, k: usize) -> f64 {
        use std::sync::atomic::Ordering::Relaxed;
        let k = k.min(K_BUCKETS - 1);
        let src = &self.sources[k];
        let Some(i) = self.index(v) else {
            src[3].fetch_add(1, Relaxed);
            return 0.7;
        };
        let c = &self.cells[i][map];
        if c[k].n >= self.min_cell {
            src[0].fetch_add(1, Relaxed);
            return c[k].mean();
        }
        let pool = |r: std::ops::RangeInclusive<usize>| {
            let (mut s, mut n) = (0.0, 0u64);
            for m in &c[r] {
                if m.n > 0 {
                    s += m.mean() * m.n as f64;
                    n += m.n;
                }
            }
            (s, n)
        };
        if k >= 3 {
            let (s, n) = pool(3..=K_BUCKETS - 1);
            if n >= self.min_cell {
                src[1].fetch_add(1, Relaxed);
                return s / n as f64;
            }
        }
        let (s, n) = pool(0..=K_BUCKETS - 1);
        if n > 0 {
            src[2].fetch_add(1, Relaxed);
            s / n as f64
        } else {
            src[3].fetch_add(1, Relaxed);
            0.7
        }
    }

    /// Team-points estimate for `v` on `map` with `k` other Runaways, by the same fallback rule as `value` (exact cell
    /// with `min_cell` samples, pooled k >= 3, (variant, map) mean), without counting lookups. None: no samples.
    pub fn team_value(&self, v: Variant, map: usize, k: usize) -> Option<f64> {
        let k = k.min(K_BUCKETS - 1);
        let i = self.index(v)?;
        let c = self.team_cells.get(i)?.get(map)?;
        if c[k].n >= self.min_cell {
            return Some(c[k].mean());
        }
        let pool = |r: std::ops::RangeInclusive<usize>| {
            let (mut s, mut n) = (0.0, 0u64);
            for m in &c[r] {
                if m.n > 0 {
                    s += m.mean() * m.n as f64;
                    n += m.n;
                }
            }
            (s, n)
        };
        if k >= 3 {
            let (s, n) = pool(3..=K_BUCKETS - 1);
            if n >= self.min_cell {
                return Some(s / n as f64);
            }
        }
        let (s, n) = pool(0..=K_BUCKETS - 1);
        (n > 0).then(|| s / n as f64)
    }

    /// Individual-points samples in cell (variant index, map, k): (n, mean, sd).
    pub fn ind_cell(&self, i: usize, map: usize, k: usize) -> (u64, f64, f64) {
        let c = &self.cells[i][map][k];
        (c.n, c.mean(), c.sd())
    }

    /// Team-points samples in cell (variant index, map, k).
    pub fn team_cell(&self, i: usize, map: usize, k: usize) -> (u64, f64, f64) {
        let c = &self.team_cells[i][map][k];
        (c.n, c.mean(), c.sd())
    }

    /// Samples in cell (variant index, map, k).
    pub fn cell_n(&self, i: usize, map: usize, k: usize) -> u64 {
        self.cells[i][map][k].n
    }

    /// Lookups by other-Runaway count k and source (exact, pooled k >= 3, map mean, default), flattened k-major.
    pub fn source_counts(&self) -> Vec<u64> {
        self.sources
            .iter()
            .flat_map(|r| {
                r.iter()
                    .map(|a| a.load(std::sync::atomic::Ordering::Relaxed))
            })
            .collect()
    }

    pub fn csv(&self, cfg: &DraftConfig, arm: &str, rep: u32) -> String {
        let mut s = String::new();
        for (i, v) in self.variants.iter().enumerate() {
            for (m, map) in cfg.maps.iter().enumerate() {
                for k in 0..K_BUCKETS {
                    let c = &self.cells[i][m][k];
                    let _ = writeln!(
                        s,
                        "{arm},{rep},{},{},{},{},{},{:.6},{:.6}",
                        cfg.roster[v.uma].name,
                        v.style.name(),
                        map.name,
                        k,
                        c.n,
                        c.mean(),
                        c.sd()
                    );
                }
            }
        }
        s
    }
}

pub const VALUE_HEADER: &str = "arm,replicate,uma,style,map,other_runaways,n,mean_points,sd_points";

pub(crate) fn arm_variants(cfg: &DraftConfig, arm: &Arm) -> Vec<Variant> {
    let mut v = Vec::new();
    for (u, r) in cfg.roster.iter().enumerate() {
        for s in r.styles(arm.runaway_ban) {
            v.push(Variant { uma: u, style: s });
        }
    }
    v
}

/// The value table of an arm that drives the policies (replicate `value_table.policy_replicate`).
pub fn build_value_table(
    cfg: &DraftConfig,
    data: &GameData,
    arm_idx: usize,
    threads: usize,
) -> ValueTable {
    build_value_table_rep(
        cfg,
        data,
        arm_idx,
        threads,
        cfg.value_table.policy_replicate,
    )
}

/// Most Runaways one race of this arm can hold: per-team cap, per-race cap, and Runaway outfits in the roster.
pub fn max_runaways_in_race(cfg: &DraftConfig, arm: &Arm) -> usize {
    let ts = cfg.rules.team_size;
    let outfits = cfg.roster.iter().filter(|u| u.runaway_capable()).count();
    let r = (2 * arm.max_runaways(ts)).min(outfits);
    arm.max_runaways_per_race.map_or(r, |c| r.min(c))
}

/// Whether (variant, other-Runaway count k) can occur in this arm (A6b S-27: only feasible strata are targeted). The
/// other Runaways must be other outfits, so a Runaway-capable outfit running another style sees at most
/// (Runaway outfits - 1) of them.
pub fn feasible_stratum(cfg: &DraftConfig, v: Variant, k: usize, r_max: usize) -> bool {
    let outfits = cfg.roster.iter().filter(|u| u.runaway_capable()).count();
    let others = outfits - cfg.roster[v.uma].runaway_capable() as usize;
    if v.style == Style::Runaway {
        k < r_max && k <= others
    } else {
        k <= r_max && k <= others
    }
}

/// Calibrates replicate `rep` of an arm's value table. Legacy design: per map, `races_per_map` races of 2 x team_size
/// random distinct outfits in random allowed styles. Targeted design (`focal_per_stratum`, A6b S-27): per map, race i
/// holds `i mod (R+1)` Runaways (R = `max_runaways_in_race`); each slot takes the variant with the fewest appearances
/// in the stratum it would land in (seeded ties); races stop once every feasible cell has the target or at
/// `races_per_map`. Every runner of every race is recorded.
pub fn build_value_table_rep(
    cfg: &DraftConfig,
    data: &GameData,
    arm_idx: usize,
    threads: usize,
    rep: u32,
) -> ValueTable {
    let arm = &cfg.arms[arm_idx];
    let variants = arm_variants(cfg, arm);
    let ts = cfg.rules.team_size;
    let max_r = arm.max_runaways(ts);
    let r_max = max_runaways_in_race(cfg, arm);
    let mut per_map: Vec<(Vec<[Moments; K_BUCKETS]>, Vec<[Moments; K_BUCKETS]>, u64)> = Vec::new();
    crate::draft::experiment::ordered_parallel(
        cfg.maps.len(),
        threads,
        |m| {
            let map = &cfg.maps[m];
            let mut cells = vec![[Moments::default(); K_BUCKETS]; variants.len()];
            let mut team = vec![[Moments::default(); K_BUCKETS]; variants.len()];
            let mut n_races = 0u64;
            for r in 0..cfg.value_table.races_per_map {
                let key = value_seed_key(cfg, rep, m, r);
                let mut rng = Rng::new(key);
                let chosen = match cfg.value_table.focal_per_stratum {
                    None => random_field(cfg, arm, max_r, &mut rng),
                    Some(target) => {
                        // Runaway counts whose races still feed an unfilled feasible cell (a Runaway lands in
                        // k = r_tot - 1, everyone else in k = r_tot); cycle through them in order.
                        let needy: Vec<usize> = (0..=r_max)
                            .filter(|&rt| {
                                variants.iter().enumerate().any(|(i, &v)| {
                                    let k = if v.style == Style::Runaway {
                                        match rt.checked_sub(1) {
                                            Some(k) => k,
                                            None => return false,
                                        }
                                    } else {
                                        rt
                                    };
                                    k < K_BUCKETS
                                        && feasible_stratum(cfg, v, k, r_max)
                                        && cells[i][k].n < target
                                })
                            })
                            .collect();
                        if needy.is_empty() {
                            break;
                        }
                        let r_tot = needy[r as usize % needy.len()];
                        targeted_field(cfg, &variants, &cells, ts, max_r, r_tot, &mut rng)
                    }
                };
                let drawn;
                let on = if cfg.value_table.draw_conditions {
                    drawn = crate::draft::next::with_conditions(cfg, m, key);
                    &drawn
                } else {
                    map
                };
                let res = run_lineups(cfg, data, arm, on, &chosen[..ts], &chosen[ts..], key);
                n_races += 1;
                let total_r = chosen.iter().filter(|v| v.style == Style::Runaway).count();
                let tp = run::team_points(&res);
                for (slot, rr) in res.iter().enumerate() {
                    let v = chosen[slot];
                    let k = total_r - (v.style == Style::Runaway) as usize;
                    let i = variants.iter().position(|&x| x == v).unwrap();
                    cells[i][k.min(K_BUCKETS - 1)].add(rr.points as f64);
                    let t = if rr.team == Team::A { tp[0] } else { tp[1] };
                    team[i][k.min(K_BUCKETS - 1)].add(t as f64);
                }
            }
            (cells, team, n_races)
        },
        |c| {
            per_map.push(c);
            Ok(())
        },
    )
    .expect("value table workers");
    let races = per_map.iter().map(|(_, _, n)| n).sum();
    let cells = (0..variants.len())
        .map(|i| per_map.iter().map(|(m, _, _)| m[i]).collect())
        .collect();
    let team_cells = (0..variants.len())
        .map(|i| per_map.iter().map(|(_, t, _)| t[i]).collect())
        .collect();
    ValueTable {
        variants,
        cells,
        team_cells,
        min_cell: cfg.value_table.min_cell,
        races,
        sources: Default::default(),
    }
}

fn random_field(cfg: &DraftConfig, arm: &Arm, max_r: usize, rng: &mut Rng) -> Vec<Variant> {
    let ts = cfg.rules.team_size;
    let mut used = std::collections::HashSet::new();
    let mut chosen: Vec<Variant> = Vec::new();
    let mut runaways = [0usize; 2];
    let mut guard = 0;
    while chosen.len() < 2 * ts && guard < 10_000 {
        guard += 1;
        let u = rng.below(cfg.roster.len());
        if used.contains(&cfg.roster[u].card_id) {
            continue;
        }
        let side = chosen.len() / ts;
        let mut styles = cfg.roster[u].styles(arm.runaway_ban);
        if runaways[side] >= max_r {
            styles.retain(|&s| s != Style::Runaway);
        }
        let Some(s) = rng.pick(&styles) else { continue };
        used.insert(cfg.roster[u].card_id);
        runaways[side] += (s == Style::Runaway) as usize;
        chosen.push(Variant { uma: u, style: s });
    }
    chosen
}

/// A field with exactly `r_tot` Runaways, at most `max_r` per team, distinct outfits, each slot filled by the
/// least-sampled variant for the stratum it lands in (ties by the seeded tie key).
fn targeted_field(
    cfg: &DraftConfig,
    variants: &[Variant],
    cells: &[[Moments; K_BUCKETS]],
    ts: usize,
    max_r: usize,
    r_tot: usize,
    rng: &mut Rng,
) -> Vec<Variant> {
    let salt = rng.next();
    let mut used = std::collections::HashSet::new();
    let pick = |want_runaway: bool,
                k: usize,
                used: &mut std::collections::HashSet<i32>|
     -> Option<Variant> {
        let k = k.min(K_BUCKETS - 1);
        let best = variants
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                (v.style == Style::Runaway) == want_runaway
                    && !used.contains(&cfg.roster[v.uma].card_id)
            })
            .min_by_key(|(i, _)| (cells[*i][k].n, tie_key(salt, *i as u64)))?;
        used.insert(cfg.roster[best.1.uma].card_id);
        Some(*best.1)
    };
    let runaways: Vec<Variant> = (0..r_tot)
        .filter_map(|_| pick(true, r_tot - 1, &mut used))
        .collect();
    let r_tot = runaways.len();
    let others: Vec<Variant> = (0..2 * ts - r_tot)
        .filter_map(|_| pick(false, r_tot, &mut used))
        .collect();
    // Split the Runaways between the teams within the per-team cap.
    let lo = r_tot.saturating_sub(max_r);
    let hi = r_tot.min(max_r);
    let a_r = lo + rng.below(hi - lo + 1);
    let mut a: Vec<Variant> = runaways[..a_r].to_vec();
    let mut b: Vec<Variant> = runaways[a_r..].to_vec();
    let mut rest = others.into_iter();
    a.extend(rest.by_ref().take(ts - a.len()));
    b.extend(rest);
    a.extend(b);
    a
}

/// Runs one race between two lineups (team A first).
pub fn run_lineups(
    cfg: &DraftConfig,
    data: &GameData,
    arm: &Arm,
    map: &CourseSpec,
    a: &[Variant],
    b: &[Variant],
    key: u64,
) -> Vec<RunnerResult> {
    let mut slots = Vec::new();
    for (t, l) in [(Team::A, a), (Team::B, b)] {
        for v in l {
            let input = cfg.roster[v.uma].horse_input_on(
                v.style,
                cfg.motivation,
                !arm.runaway_ban,
                cfg.stat_override.as_ref(),
                cfg.aptitude_rule.as_ref(),
                data,
                map,
            );
            slots.push(SlotSpec {
                team: t,
                style: v.style,
                input,
            });
        }
    }
    let setup = run::build_race_slots(cfg.race_type, map, slots, key);
    run::run_race(data, &cfg.rules, &setup)
}

/// Draft state as both sides see it.
#[derive(Clone, Debug, Default)]
pub struct DraftState {
    pub goddess: Option<Goddess>,
    pub tiebreaker: usize,
    /// Per side, map picks in order (indices into `maps`), and which of them the other side vetoed.
    pub map_picks: [Vec<usize>; 2],
    pub map_vetoed: [Vec<usize>; 2],
    pub banned: Vec<usize>,
    pub picks: [Vec<usize>; 2],
    pub vetoed: [Vec<usize>; 2],
    /// (step, side, action, target name) in order.
    pub log: Vec<(usize, Option<Side>, Action, String)>,
    /// Greedy choices that had a tie for best, broken by the seeded tie key (A5-07).
    pub ties: u32,
    /// P3 (D1 S-01): per pre-ban decision, (uma step index, chosen outfit, the choice re-evaluated at the same state
    /// with each `Ctx::ablate` role group disabled; None when nothing is left). Empty unless `ablate` is set.
    pub p3: Vec<(usize, usize, Vec<Option<usize>>)>,
}

impl DraftState {
    /// Outfits (card_id) banned or picked: gone for both teams.
    fn used_cards(&self, cfg: &DraftConfig) -> std::collections::HashSet<i32> {
        self.banned
            .iter()
            .chain(self.picks.iter().flatten())
            .map(|&u| cfg.roster[u].card_id)
            .collect()
    }
    pub fn available_umas(&self, cfg: &DraftConfig) -> Vec<usize> {
        let used = self.used_cards(cfg);
        (0..cfg.roster.len())
            .filter(|&u| !used.contains(&cfg.roster[u].card_id))
            .collect()
    }
    /// A side's Umas after the other side's vetoes.
    pub fn kept(&self, side: Side) -> Vec<usize> {
        let k = side.index();
        self.picks[k]
            .iter()
            .copied()
            .filter(|u| !self.vetoed[k].contains(u))
            .collect()
    }
    pub fn surviving_maps(&self, side: Side) -> Vec<usize> {
        let k = side.index();
        self.map_picks[k]
            .iter()
            .copied()
            .filter(|m| !self.map_vetoed[k].contains(m))
            .collect()
    }
    /// The race maps in race order (a missing pick is skipped).
    pub fn race_maps(&self, order: &[String]) -> Vec<usize> {
        let mut out = Vec::new();
        for t in order {
            if t == "TB" {
                out.push(self.tiebreaker);
            } else if let Some((side, k)) = parse_order_token(t)
                && let Some(&m) = self.surviving_maps(side).get(k)
            {
                out.push(m);
            }
        }
        out
    }
}

/// A side's map limits: (max Dirt, max per distance category [4]), with Darley Arabian per `MapRules::arabian`.
pub fn map_limits(
    cfg: &DraftConfig,
    classes: &[(usize, bool)],
    st: &DraftState,
) -> (usize, [usize; 4]) {
    let mut dirt = cfg.map_rules.max_dirt;
    let mut per = [cfg.map_rules.max_per_distance; 4];
    if st.goddess == Some(Goddess::Arabian) {
        let (cat, is_dirt) = classes[st.tiebreaker];
        match cfg.map_rules.arabian {
            ArabianRule::DistanceOnly => per[cat] += 1,
            ArabianRule::DistanceAndDirt => {
                per[cat] += 1;
                dirt += is_dirt as usize;
            }
            ArabianRule::DirtInsteadOfDistance => {
                if is_dirt {
                    dirt += 1
                } else {
                    per[cat] += 1
                }
            }
        }
    }
    (dirt, per)
}

fn legal_maps(
    cfg: &DraftConfig,
    classes: &[(usize, bool)],
    st: &DraftState,
    side: Side,
) -> Vec<usize> {
    let mine = &st.map_picks[side.index()];
    let dirt = mine.iter().filter(|&&m| classes[m].1).count();
    let (max_dirt, per) = map_limits(cfg, classes, st);
    (0..cfg.maps.len())
        .filter(|&m| {
            m != st.tiebreaker && !st.map_picks[0].contains(&m) && !st.map_picks[1].contains(&m)
        })
        .filter(|&m| !classes[m].1 || dirt < max_dirt)
        .filter(|&m| {
            mine.iter()
                .filter(|&&x| classes[x].0 == classes[m].0)
                .count()
                < per[classes[m].0]
        })
        .collect()
}

/// Everything a drafter needs to evaluate.
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    pub cfg: &'a DraftConfig,
    pub arm: &'a Arm,
    pub format: &'a Format,
    /// This arm's table: Uma and lineup choices.
    pub table: &'a ValueTable,
    /// The reference table for map preferences (A5-05; the same in every arm unless `map_reference = own_arm`).
    pub map_table: &'a ValueTable,
    /// Seeds tie-breaks (A5-07); set per match.
    pub salt: u64,
    /// P3 role groups (D1 S-01): when non-empty, every greedy pre-ban decision is also re-evaluated with each group's
    /// roles disabled (recorded in `DraftState::p3`; the draft itself always follows the original choice).
    pub ablate: &'a [Vec<Variant>],
}

/// Seeded tie key: among equal scores the higher key wins, so no list order (roster order, Runaway-first style order)
/// decides ties.
pub(crate) fn tie_key(salt: u64, x: u64) -> u64 {
    run::splitmix64(salt ^ x.wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

const TIE_EPS: f64 = 1e-12;

/// Team points per race when a lookup has no samples: half of the 7 points a race gives out.
pub const TEAM_DEFAULT: f64 = 3.5;

impl Ctx<'_> {
    /// A drafter value from `t` by the config's basis (same fallback rules as `ValueTable::value`).
    pub fn val(&self, t: &ValueTable, v: Variant, m: usize, k: usize) -> f64 {
        match self.cfg.value_basis {
            ValueBasis::Individual => t.value(v, m, k),
            ValueBasis::Team => t.team_value(v, m, k).unwrap_or(TEAM_DEFAULT),
        }
    }

    /// Best allowed style of an Uma and its summed value over `maps`, given `k` Runaways among the others.
    fn best(&self, u: usize, maps: &[usize], k: usize) -> (Style, f64) {
        self.best_masked(u, maps, k, &[])
    }

    /// `best` with the roles in `mask` disabled; an Uma with no role left scores -inf.
    fn best_masked(&self, u: usize, maps: &[usize], k: usize, mask: &[Variant]) -> (Style, f64) {
        let mut best: Option<(Style, f64)> = None;
        for s in self.cfg.roster[u].styles(self.arm.runaway_ban) {
            let v = Variant { uma: u, style: s };
            if mask.contains(&v) {
                continue;
            }
            let x: f64 = maps.iter().map(|&m| self.val(self.table, v, m, k)).sum();
            let better = match best {
                None => true,
                Some((bs, bx)) => {
                    x > bx + TIE_EPS
                        || ((x - bx).abs() <= TIE_EPS
                            && tie_key(self.salt, (u * 8 + s as usize) as u64)
                                > tie_key(self.salt, (u * 8 + bs as usize) as u64))
                }
            };
            if better {
                best = Some((s, x));
            }
        }
        best.unwrap_or((Style::Front, f64::NEG_INFINITY))
    }

    /// Runaways expected among already drafted Umas (both sides), by their best style, at most the arm's cap per side.
    fn expected_runaways(&self, st: &DraftState, maps: &[usize], except: Option<usize>) -> usize {
        self.expected_runaways_masked(st, maps, except, &[])
    }

    fn expected_runaways_masked(
        &self,
        st: &DraftState,
        maps: &[usize],
        except: Option<usize>,
        mask: &[Variant],
    ) -> usize {
        let cap = self.arm.max_runaways(self.cfg.rules.team_size);
        [Side::First, Side::Second]
            .iter()
            .map(|&side| {
                st.kept(side)
                    .into_iter()
                    .filter(|&u| {
                        Some(u) != except && {
                            let (s, x) = self.best_masked(u, maps, 0, mask);
                            x.is_finite() && s == Style::Runaway
                        }
                    })
                    .count()
                    .min(cap)
            })
            .sum()
    }

    /// Runaway edge of a map in the reference table. `best_vs_best` (default, A6b S-28): best Runaway variant minus the
    /// best non-Runaway variant, both optimized the same way. `best_vs_mean`: minus the mean non-Runaway (the first
    /// harness rule; it overstates Runaway maps, kept as a sensitivity).
    pub(crate) fn runaway_edge(&self, m: usize) -> Option<f64> {
        let (mut best_r, mut best_o, mut sum, mut n) =
            (f64::NEG_INFINITY, f64::NEG_INFINITY, 0.0, 0);
        for &v in &self.map_table.variants {
            let x = self.val(self.map_table, v, m, 0);
            if v.style == Style::Runaway {
                best_r = best_r.max(x);
            } else {
                best_o = best_o.max(x);
                sum += x;
                n += 1;
            }
        }
        let other = match self.cfg.map_edge {
            MapEdge::BestVsBest => best_o,
            MapEdge::BestVsMean => sum / n.max(1) as f64,
        };
        (best_r.is_finite() && n > 0).then(|| best_r - other)
    }
}

/// The best candidate; ties broken by the seeded tie key. Returns (choice, whether there was a tie for best).
fn argmax(v: &[usize], salt: u64, f: impl Fn(usize) -> f64) -> Option<(usize, bool)> {
    let mut best: Option<(usize, f64)> = None;
    let mut tie = false;
    for &x in v {
        let s = f(x);
        match best {
            None => best = Some((x, s)),
            Some((bx, bs)) => {
                if s > bs + TIE_EPS {
                    best = Some((x, s));
                    tie = false;
                } else if (s - bs).abs() <= TIE_EPS {
                    tie = true;
                    if tie_key(salt, x as u64) > tie_key(salt, bx as u64) {
                        best = Some((x, s));
                    }
                }
            }
        }
    }
    best.map(|b| (b.0, tie))
}

fn choose_map(
    ctx: &Ctx,
    p: &Policy,
    cand: &[usize],
    prefer_high_edge: bool,
    rng: &mut Rng,
    ties: &mut u32,
) -> Option<usize> {
    let want_high = match p.map {
        MapPolicy::Random => return rng.pick(cand),
        MapPolicy::ProRunaway => prefer_high_edge,
        MapPolicy::AntiRunaway => !prefer_high_edge,
    };
    if cand.iter().all(|&m| ctx.runaway_edge(m).is_none()) {
        return rng.pick(cand);
    }
    let (m, tie) = argmax(cand, ctx.salt, |m| {
        let e = ctx.runaway_edge(m).unwrap_or(0.0);
        if want_high { e } else { -e }
    })?;
    *ties += tie as u32;
    Some(m)
}

/// Runs the whole draft. `policies[side]` drafts for that side.
pub fn run_draft(
    ctx: &Ctx,
    data: &GameData,
    policies: [&Policy; 2],
    rng: &mut Rng,
) -> Result<DraftState, String> {
    let cfg = ctx.cfg;
    let classes: Vec<(usize, bool)> = cfg.maps.iter().map(|m| map_class(data, m)).collect();
    let goddess = cfg.goddesses[rng.below(cfg.goddesses.len())];
    let mut st = DraftState {
        goddess: Some(goddess),
        ..Default::default()
    };
    st.log
        .push((0, None, Action::PickMap, format!("goddess:{goddess:?}")));
    let mut tbw: Vec<f64> = classes
        .iter()
        .map(|&c| cfg.tiebreaker_weights.weight(c))
        .collect();
    if !tbw.iter().any(|&w| w > 0.0) {
        return Err("every map has tiebreaker weight 0".into());
    }
    st.tiebreaker = if goddess == Goddess::Turk && tbw.iter().filter(|&&w| w > 0.0).count() >= 3 {
        // Three candidates (weighted, without replacement); each side bans one blind (as it would veto an opponent's
        // map), the rest are drawn from.
        let mut cand: Vec<usize> = Vec::new();
        while cand.len() < 3 {
            let m = rng.weighted(&tbw);
            tbw[m] = 0.0;
            cand.push(m);
        }
        st.log.push((
            0,
            None,
            Action::VetoMap,
            format!(
                "tiebreaker_candidates:{}",
                cand.iter()
                    .map(|&m| cfg.maps[m].name.as_str())
                    .collect::<Vec<_>>()
                    .join(";")
            ),
        ));
        let bans: Vec<usize> = [Side::First, Side::Second]
            .iter()
            .map(|s| choose_map(ctx, policies[s.index()], &cand, false, rng, &mut st.ties).unwrap())
            .collect();
        for (s, &b) in [Side::First, Side::Second].iter().zip(&bans) {
            st.log.push((
                0,
                Some(*s),
                Action::VetoMap,
                format!("tiebreaker_ban:{}", cfg.maps[b].name),
            ));
        }
        let rest: Vec<usize> = cand.iter().copied().filter(|m| !bans.contains(m)).collect();
        rng.pick(&rest).unwrap()
    } else {
        rng.weighted(&tbw)
    };
    st.log.push((
        0,
        None,
        Action::PickMap,
        format!("tiebreaker:{}", cfg.maps[st.tiebreaker].name),
    ));
    for (i, step) in cfg.draft.map_steps.iter().enumerate() {
        let (side, p) = (step.side, policies[step.side.index()]);
        let target = match step.action {
            Action::PickMap => {
                let cand = legal_maps(cfg, &classes, &st, side);
                let m = choose_map(ctx, p, &cand, true, rng, &mut st.ties)
                    .ok_or("no legal map pick")?;
                st.map_picks[side.index()].push(m);
                m
            }
            Action::VetoMap => {
                let o = side.other().index();
                let cand: Vec<usize> = st.map_picks[o]
                    .iter()
                    .copied()
                    .filter(|m| !st.map_vetoed[o].contains(m))
                    .collect();
                // Veto the opponent's map that suits *us* least: the reverse of our own preference.
                let m =
                    choose_map(ctx, p, &cand, false, rng, &mut st.ties).ok_or("no map to veto")?;
                st.map_vetoed[o].push(m);
                m
            }
            a => return Err(format!("{a:?} in map_steps")),
        };
        st.log.push((
            i + 1,
            Some(side),
            step.action,
            cfg.maps[target].name.clone(),
        ));
    }
    let maps = st.race_maps(&cfg.map_rules.race_order);
    let base = cfg.draft.map_steps.len() + 1;
    let n_prebans = ctx.format.ban_steps().len();
    let uma_steps: Vec<Step> = ctx
        .format
        .ban_steps()
        .into_iter()
        .chain(cfg.draft.uma_steps.iter().copied())
        .collect();
    for (i, step) in uma_steps.iter().enumerate() {
        let (side, p) = (step.side, policies[step.side.index()]);
        let target = match step.action {
            Action::BanUma | Action::PickUma => {
                let cand = st.available_umas(cfg);
                let u = match p.uma {
                    UmaPolicy::Random => rng.pick(&cand),
                    UmaPolicy::Greedy => {
                        let k = ctx.expected_runaways(&st, &maps, None);
                        argmax(&cand, ctx.salt, |u| ctx.best(u, &maps, k).1).map(|(u, t)| {
                            st.ties += t as u32;
                            u
                        })
                    }
                }
                .ok_or("no Uma left to ban or pick")?;
                if step.action == Action::BanUma
                    && i < n_prebans
                    && !ctx.ablate.is_empty()
                    && p.uma == UmaPolicy::Greedy
                {
                    let alt = ctx
                        .ablate
                        .iter()
                        .map(|mask| {
                            let k = ctx.expected_runaways_masked(&st, &maps, None, mask);
                            let live: Vec<usize> = cand
                                .iter()
                                .copied()
                                .filter(|&x| ctx.best_masked(x, &maps, k, mask).1.is_finite())
                                .collect();
                            argmax(&live, ctx.salt, |x| ctx.best_masked(x, &maps, k, mask).1)
                                .map(|(x, _)| x)
                        })
                        .collect();
                    st.p3.push((i, u, alt));
                }
                if step.action == Action::BanUma {
                    st.banned.push(u);
                } else {
                    st.picks[side.index()].push(u);
                }
                u
            }
            Action::VetoUma => {
                let o = side.other();
                let cand = st.kept(o);
                let u = match p.uma {
                    UmaPolicy::Random => rng.pick(&cand),
                    UmaPolicy::Greedy => argmax(&cand, ctx.salt, |u| {
                        let k = ctx.expected_runaways(&st, &maps, Some(u));
                        ctx.best(u, &maps, k).1
                    })
                    .map(|(u, t)| {
                        st.ties += t as u32;
                        u
                    }),
                }
                .ok_or("no Uma to veto")?;
                st.vetoed[o.index()].push(u);
                u
            }
            a => return Err(format!("{a:?} in uma_steps")),
        };
        st.log.push((
            base + i,
            Some(side),
            step.action,
            cfg.roster[target].name.clone(),
        ));
    }
    Ok(st)
}

/// Picks `team_size` of a side's kept Umas and a style for each, for the whole match. A greedy side predicts the
/// opponent's Runaways from the opponent's own declared policy and bench choice (A5-08).
pub fn choose_lineup(
    ctx: &Ctx,
    p: &Policy,
    opp: &Policy,
    st: &DraftState,
    side: Side,
    maps: &[usize],
    rng: &mut Rng,
) -> Vec<Variant> {
    let cfg = ctx.cfg;
    let ts = cfg.rules.team_size;
    let max_r = ctx.arm.max_runaways(ts);
    let kept = st.kept(side);
    match p.uma {
        UmaPolicy::Random => random_lineup(ctx, &kept, rng),
        UmaPolicy::Greedy => {
            let opp_kept = st.kept(side.other());
            let opp_r = match opp.uma {
                // The opponent's greedy lineup, assuming it counts our Runaway-best Umas (capped) against it.
                UmaPolicy::Greedy => {
                    let ours = kept
                        .iter()
                        .filter(|&&u| ctx.best(u, maps, 0).0 == Style::Runaway)
                        .count()
                        .min(max_r);
                    greedy_lineup(ctx, &opp_kept, maps, ours)
                        .iter()
                        .filter(|v| v.style == Style::Runaway)
                        .count()
                }
                // Expected Runaways of a random lineup: each kept Uma plays with probability ts / kept and picks
                // Runaway with probability 1 / (its allowed styles); rounded, capped.
                UmaPolicy::Random => {
                    let e: f64 = opp_kept
                        .iter()
                        .map(|&u| {
                            let st = cfg.roster[u].styles(ctx.arm.runaway_ban);
                            let r =
                                st.contains(&Style::Runaway) as u8 as f64 / st.len().max(1) as f64;
                            r * ts as f64 / opp_kept.len().max(ts) as f64
                        })
                        .sum();
                    (e.round() as usize).min(max_r)
                }
            };
            greedy_lineup(ctx, &kept, maps, opp_r)
        }
    }
}

fn random_lineup(ctx: &Ctx, kept: &[usize], rng: &mut Rng) -> Vec<Variant> {
    let ts = ctx.cfg.rules.team_size;
    let max_r = ctx.arm.max_runaways(ts);
    let mut pool = kept.to_vec();
    let mut out = Vec::new();
    let mut runaways = 0;
    while out.len() < ts {
        let u = pool.remove(rng.below(pool.len()));
        let mut styles = ctx.cfg.roster[u].styles(ctx.arm.runaway_ban);
        if runaways >= max_r {
            styles.retain(|&s| s != Style::Runaway);
        }
        let s = rng.pick(&styles).unwrap_or(Style::Front);
        runaways += (s == Style::Runaway) as usize;
        out.push(Variant { uma: u, style: s });
    }
    out
}

/// Best lineup by summed table value over `maps`, given `opp_r` opposing Runaways. Ties go to the higher seeded key.
fn greedy_lineup(ctx: &Ctx, kept: &[usize], maps: &[usize], opp_r: usize) -> Vec<Variant> {
    let cfg = ctx.cfg;
    let ts = cfg.rules.team_size;
    let max_r = ctx.arm.max_runaways(ts);
    let mut best: Option<(Vec<Variant>, f64, u64)> = None;
    for bench in 0..kept.len() {
        let umas: Vec<usize> = kept
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != bench || kept.len() <= ts)
            .map(|(_, &u)| u)
            .take(ts)
            .collect();
        let options: Vec<Vec<Style>> = umas
            .iter()
            .map(|&u| cfg.roster[u].styles(ctx.arm.runaway_ban))
            .collect();
        let total: usize = options.iter().map(Vec::len).product();
        for code in 0..total {
            let mut c = code;
            let lineup: Vec<Variant> = umas
                .iter()
                .zip(&options)
                .map(|(&u, o)| {
                    let s = o[c % o.len()];
                    c /= o.len();
                    Variant { uma: u, style: s }
                })
                .collect();
            let own_r = lineup.iter().filter(|v| v.style == Style::Runaway).count();
            if own_r > max_r {
                continue;
            }
            let score: f64 = lineup
                .iter()
                .map(|&v| {
                    let k = own_r - (v.style == Style::Runaway) as usize + opp_r;
                    maps.iter()
                        .map(|&m| ctx.val(ctx.table, v, m, k))
                        .sum::<f64>()
                })
                .sum();
            let mut sorted: Vec<(usize, usize)> =
                lineup.iter().map(|v| (v.uma, v.style as usize)).collect();
            sorted.sort();
            let key = sorted
                .iter()
                .fold(ctx.salt, |h, &(u, s)| tie_key(h, (u * 8 + s) as u64));
            let better = match &best {
                None => true,
                Some((_, bs, bk)) => {
                    score > bs + TIE_EPS || ((score - bs).abs() <= TIE_EPS && key > *bk)
                }
            };
            if better {
                best = Some((lineup, score, key));
            }
        }
    }
    best.map(|b| b.0).unwrap()
}

pub const DRAFT_ACTIONS_HEADER: &str =
    "arm,format,matchup,match,policy_first,policy_second,step,side,action,target";
pub const DRAFT_RUNNERS_HEADER: &str =
    "arm,format,matchup,match,race_no,map,course_set_id,race_key,seed,uma,first_side";
pub const DRAFT_MATCHES_HEADER: &str = "arm,format,matchup,match,goddess,policy_a,policy_b,first_side_policy,maps,lineup_a,lineup_b,runaways_a,runaways_b,runaway_capable_banned,races_played,points_a,points_b,winner,first_side,ties";
pub const DRAFT_SUMMARY_HEADER: &str = "arm,format,matchup,policy_a,policy_b,n,p_a_wins,p_first_side_wins,mean_runaways_a,mean_runaways_b,p_runaway_capable_banned,p_more_runaways_wins,n_unequal_runaways";

struct MatchOut {
    actions: String,
    runners: String,
    line: String,
    races: u64,
    a_won: bool,
    first_won: bool,
    banned: bool,
    na: usize,
    nb: usize,
    decided_unequal: Option<bool>,
}

/// The (season, weather, ground) of `map` in match `m`, drawn from `cfg.conditions` by weight (same in every arm).
pub(crate) fn draw_conditions(cfg: &DraftConfig, m: u32, map: usize) -> Option<&ConditionRow> {
    if cfg.conditions.is_empty() {
        return None;
    }
    let total: f64 = cfg.conditions.iter().map(|c| c.weight).sum();
    let x = (run::race_key(
        cfg.base_seed,
        TAG_COND,
        m as u64,
        cfg.maps[map].course_set_id as u64,
        0,
    ) >> 11) as f64
        / (1u64 << 53) as f64
        * total;
    let mut acc = 0.0;
    for c in &cfg.conditions {
        acc += c.weight;
        if x < acc {
            return Some(c);
        }
    }
    cfg.conditions.last()
}

fn run_one_match(
    ctx: &Ctx,
    data: &GameData,
    mi: usize,
    mu: &Matchup,
    m: u32,
) -> Result<MatchOut, String> {
    let (cfg, arm) = (ctx.cfg, ctx.arm);
    let ctx = &Ctx {
        salt: run::race_key(cfg.base_seed, TAG_TIE, mi as u64, m as u64, 0),
        ..*ctx
    };
    let label = format!("{}_vs_{}", mu.a, mu.b);
    let armf = format!("{},{}", arm.name, ctx.format.name);
    let (pa, pb) = (cfg.policy(&mu.a), cfg.policy(&mu.b));
    let a_first = match cfg.first_side {
        FirstSide::CoinFlip => {
            run::race_key(cfg.base_seed, TAG_COIN, mi as u64, m as u64, 0) & 1 == 0
        }
        FirstSide::Alternate => m % 2 == 0,
    };
    let pol = if a_first { [pa, pb] } else { [pb, pa] };
    let mut rng = Rng::new(run::race_key(
        cfg.base_seed,
        TAG_DRAFT,
        mi as u64,
        m as u64,
        0,
    ));
    let st = run_draft(ctx, data, pol, &mut rng)?;
    let mut actions = String::new();
    for (step, side, action, target) in &st.log {
        let side = side.map_or("none".to_string(), |s| format!("{s:?}"));
        let _ = writeln!(
            actions,
            "{armf},{label},{m},{},{},{step},{side},{:?},{target}",
            pol[0].name, pol[1].name, action
        );
    }
    let maps = st.race_maps(&cfg.map_rules.race_order);
    let (side_a, side_b) = if a_first {
        (Side::First, Side::Second)
    } else {
        (Side::Second, Side::First)
    };
    let la = choose_lineup(ctx, pa, pb, &st, side_a, &maps, &mut rng);
    let lb = choose_lineup(ctx, pb, pa, &st, side_b, &maps, &mut rng);
    let mut runners = String::new();
    let o = play_match(&cfg.rules, |k| {
        let mut map = cfg.maps[maps[k]].clone();
        if let Some(c) = draw_conditions(cfg, m, maps[k]) {
            map.season = c.season;
            map.weather = c.weather;
            map.ground_condition = c.ground_condition;
        }
        if st.goddess == Some(Goddess::Barb) {
            map.weather = 1;
            map.ground_condition = 1;
        }
        let map = &map;
        let key = draft_seed_key(cfg, m, k);
        let res = run_lineups(cfg, data, arm, map, &la, &lb, key);
        for r in &res {
            let v = if r.team == Team::A {
                la[r.slot]
            } else {
                lb[r.slot - la.len()]
            };
            let _ = writeln!(
                runners,
                "{armf},{label},{m},{},{},{},{key},{},{},{},{}",
                k + 1,
                map.name,
                map.course_set_id,
                run::engine_seed(key),
                cfg.roster[v.uma].name,
                if a_first { "A" } else { "B" },
                crate::draft::experiment::runner_fields(r)
            );
        }
        run::team_points(&res)
    });
    let rcount = |l: &[Variant]| l.iter().filter(|v| v.style == Style::Runaway).count();
    let (na, nb) = (rcount(&la), rcount(&lb));
    let banned = st.banned.iter().any(|&u| cfg.roster[u].runaway_capable());
    let winner = o.winner.map_or("draw", |t| t.label());
    let fmt = |l: &[Variant]| {
        l.iter()
            .map(|v| format!("{}:{}", cfg.roster[v.uma].name, v.style.name()))
            .collect::<Vec<_>>()
            .join(";")
    };
    let map_names = maps
        .iter()
        .map(|&x| cfg.maps[x].name.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let line = format!(
        "{armf},{label},{m},{:?},{},{},{},{map_names},{},{},{na},{nb},{},{},{},{},{winner},{},{}\n",
        st.goddess.unwrap_or(Goddess::None),
        pa.name,
        pb.name,
        pol[0].name,
        fmt(&la),
        fmt(&lb),
        banned as u8,
        o.races_played,
        o.points[0],
        o.points[1],
        if a_first { "A" } else { "B" },
        st.ties
    );
    let a_won = o.winner == Some(Team::A);
    Ok(MatchOut {
        actions,
        runners,
        line,
        races: o.races_played as u64,
        a_won,
        first_won: o.winner == Some(if a_first { Team::A } else { Team::B }),
        banned,
        na,
        nb,
        decided_unequal: (na != nb && o.winner.is_some()).then_some((na > nb) == a_won),
    })
}

/// Runs every (arm, matchup) for `cfg.matches` matches. Team A in all outputs = matchup policy `a` (it drafts first
/// in even matches, second in odd ones). Output is the same for any thread count. Returns races simulated.
pub fn run_all(
    cfg: &DraftConfig,
    data: &GameData,
    prov: &Provenance,
    out: &Path,
    threads: usize,
) -> std::io::Result<u64> {
    run_draft_chunked(cfg, data, prov, out, threads, None, None, |_, _, _, _| {})
}

/// Per (arm, format, matchup) group: integer tallies over its matches (summed across chunks).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct GroupTally {
    n: u64,
    a_won: u64,
    first_won: u64,
    banned: u64,
    sum_na: u64,
    sum_nb: u64,
    more_won: u64,
    unequal: u64,
}

const TALLY_HEADER: &str = "group,n,a_won,first_won,banned,sum_na,sum_nb,more_won,unequal";
const SOURCES_HEADER: &str = "arm,other_runaways,exact,pooled_k3plus,map_mean,default";

/// The draft run, optionally in `chunks` checkpointed chunks under `out/chunks/` (see `experiment::run_chunked`; a
/// resume must have the same run header). Value tables are built once and saved in `out/tables/` (exact f64 JSON),
/// then the (group, match) list is split into contiguous chunks. Each chunk writes its rows, its group tallies and its
/// value-lookup counts; the merge concatenates rows in order and sums tallies and counts, so a chunked run's merged
/// output equals the unchunked one byte for byte. `progress(k, n, races, secs)` after each chunk run now.
pub fn run_draft_chunked(
    cfg: &DraftConfig,
    data: &GameData,
    prov: &Provenance,
    out: &Path,
    threads: usize,
    chunks: Option<usize>,
    only: Option<(usize, usize)>,
    mut progress: impl FnMut(usize, usize, u64, f64),
) -> std::io::Result<u64> {
    use crate::draft::experiment::RUN_HEADER_FILE;
    let n_chunks = chunks.unwrap_or(1);
    if n_chunks == 0 {
        return Err(std::io::Error::other("chunks must be >= 1"));
    }
    std::fs::create_dir_all(out)?;
    let work = if chunks.is_some() {
        out.join("chunks")
    } else {
        out.join(".work")
    };
    std::fs::create_dir_all(&work)?;
    if chunks.is_some() {
        let header = format!("{}# chunks={n_chunks}\n", prov.header());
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
    }
    let mut races = 0u64;
    // Value tables, one per arm, checkpointed.
    let tdir = out.join("tables");
    std::fs::create_dir_all(&tdir)?;
    // tables[ai] drives arm ai's policies (replicate `policy_replicate`); others[ai] holds the other replicates.
    let mut tables = Vec::new();
    let mut others: Vec<Vec<(u32, ValueTable)>> = Vec::new();
    let reps = cfg.value_table.replicates;
    for ai in 0..cfg.arms.len() {
        let mut arm_reps = Vec::new();
        for rep in 0..reps {
            let p = if rep == 0 {
                tdir.join(format!("arm{ai}.json"))
            } else {
                tdir.join(format!("arm{ai}_rep{rep}.json"))
            };
            let table: ValueTable = match std::fs::read_to_string(&p) {
                Ok(t) => serde_json::from_str(&t).map_err(std::io::Error::other)?,
                Err(_) => {
                    let t = std::time::Instant::now();
                    let table = build_value_table_rep(cfg, data, ai, threads, rep);
                    races += table.races;
                    let tmp = p.with_extension("json.tmp");
                    std::fs::write(
                        &tmp,
                        serde_json::to_string(&table).map_err(std::io::Error::other)?,
                    )?;
                    crate::draft::run::rename_retry(&tmp, &p)?;
                    if chunks.is_some() {
                        println!(
                            "value table arm {}/{} replicate {rep}: {} races in {:.1}s",
                            ai + 1,
                            cfg.arms.len(),
                            table.races,
                            t.elapsed().as_secs_f64()
                        );
                    }
                    table
                }
            };
            arm_reps.push((rep, table));
        }
        let i = arm_reps
            .iter()
            .position(|(r, _)| *r == cfg.value_table.policy_replicate)
            .unwrap();
        tables.push(arm_reps.remove(i).1);
        others.push(arm_reps);
    }
    // A5-05: one reference table for map preferences, from the first arm without the ban.
    let reference = cfg.arms.iter().position(|a| !a.runaway_ban);
    let mut groups = Vec::new();
    for (ai, arm) in cfg.arms.iter().enumerate() {
        let map_table = match (cfg.map_reference, reference) {
            (MapReference::Common, Some(r)) => &tables[r],
            _ => &tables[ai],
        };
        for format in &cfg.formats {
            for (mi, mu) in cfg.matchups.iter().enumerate() {
                let ctx = Ctx {
                    cfg,
                    arm,
                    format,
                    table: &tables[ai],
                    map_table,
                    salt: 0,
                    ablate: &[],
                };
                groups.push((ai, ctx, mi, mu));
            }
        }
    }
    let per = cfg.matches as usize;
    let total = groups.len() * per;
    for k in 0..n_chunks {
        if only.is_some_and(|(a, b)| k < a || k >= b) {
            continue;
        }
        let done = work.join(format!("{k:04}"));
        if done.is_dir() {
            continue;
        }
        let tmp = work.join(format!("{k:04}.tmp"));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp)?;
        }
        std::fs::create_dir_all(&tmp)?;
        let t = std::time::Instant::now();
        let range = crate::draft::experiment::chunk_range(total, Some((k, n_chunks)));
        let start = range.start;
        let before: Vec<Vec<u64>> = tables.iter().map(|t| t.source_counts()).collect();
        let open = |n: &str| std::fs::File::create(tmp.join(n)).map(std::io::BufWriter::new);
        let (mut acts, mut runners, mut matches) = (
            open("draft_actions.rows")?,
            open("draft_runners.rows")?,
            open("draft_matches.rows")?,
        );
        let mut tally = vec![GroupTally::default(); groups.len()];
        let mut chunk_races = 0u64;
        crate::draft::experiment::ordered_parallel(
            range.len(),
            threads,
            |i| {
                let (g, m) = ((start + i) / per, (start + i) % per);
                let (_, ctx, mi, mu) = &groups[g];
                (g, run_one_match(ctx, data, *mi, mu, m as u32))
            },
            |(g, r)| {
                let o = r.map_err(std::io::Error::other)?;
                acts.write_all(o.actions.as_bytes())?;
                runners.write_all(o.runners.as_bytes())?;
                matches.write_all(o.line.as_bytes())?;
                chunk_races += o.races;
                let t = &mut tally[g];
                t.n += 1;
                t.a_won += o.a_won as u64;
                t.first_won += o.first_won as u64;
                t.banned += o.banned as u64;
                t.sum_na += o.na as u64;
                t.sum_nb += o.nb as u64;
                if let Some(w) = o.decided_unequal {
                    t.unequal += 1;
                    t.more_won += w as u64;
                }
                Ok(())
            },
        )?;
        for f in [&mut acts, &mut runners, &mut matches] {
            f.flush()?;
        }
        // Close the files before the directory rename: Windows refuses to rename a directory holding open files
        // (os error 5, seen on the first pilot chunk).
        drop((acts, runners, matches));
        let mut s = format!("{TALLY_HEADER}\n");
        for (g, t) in tally.iter().enumerate().filter(|(_, t)| t.n > 0) {
            let _ = writeln!(
                s,
                "{g},{},{},{},{},{},{},{},{}",
                t.n, t.a_won, t.first_won, t.banned, t.sum_na, t.sum_nb, t.more_won, t.unequal
            );
        }
        std::fs::write(tmp.join("tally.csv"), s)?;
        let mut s = format!("{SOURCES_HEADER}\n");
        for (ai, tb) in tables.iter().enumerate() {
            let c = tb.source_counts();
            for k in 0..K_BUCKETS {
                let d: Vec<u64> = (0..4)
                    .map(|j| c[4 * k + j] - before[ai][4 * k + j])
                    .collect();
                let _ = writeln!(s, "{ai},{k},{},{},{},{}", d[0], d[1], d[2], d[3]);
            }
        }
        std::fs::write(tmp.join("sources.csv"), s)?;
        crate::draft::run::rename_retry(&tmp, &done)?;
        races += chunk_races;
        progress(k, n_chunks, chunk_races, t.elapsed().as_secs_f64());
    }
    // Merge, once every chunk is done (a run split over machines merges on the machine that holds them all).
    if crate::draft::experiment::missing_chunks(&work, n_chunks) > 0 {
        return Ok(races);
    }
    let open = |n: &str, h: &str| -> std::io::Result<std::io::BufWriter<std::fs::File>> {
        let mut f = std::io::BufWriter::new(std::fs::File::create(out.join(n))?);
        f.write_all(prov.header().as_bytes())?;
        writeln!(f, "{h}")?;
        Ok(f)
    };
    let mut vt = open("value_table.csv", VALUE_HEADER)?;
    for (ai, arm) in cfg.arms.iter().enumerate() {
        let mut all: Vec<(u32, &ValueTable)> =
            vec![(cfg.value_table.policy_replicate, &tables[ai])];
        all.extend(others[ai].iter().map(|(r, t)| (*r, t)));
        all.sort_by_key(|(r, _)| *r);
        for (rep, t) in all {
            vt.write_all(t.csv(cfg, &arm.name, rep).as_bytes())?;
        }
    }
    vt.flush()?;
    let mut tally = vec![GroupTally::default(); groups.len()];
    let mut sources = vec![[[0u64; 4]; K_BUCKETS]; cfg.arms.len()];
    for (name, header) in [
        ("draft_actions", DRAFT_ACTIONS_HEADER.to_string()),
        (
            "draft_runners",
            format!("{DRAFT_RUNNERS_HEADER},{RUNNER_COLUMNS}"),
        ),
        ("draft_matches", DRAFT_MATCHES_HEADER.to_string()),
    ] {
        let mut f = open(&format!("{name}.csv"), &header)?;
        for k in 0..n_chunks {
            let mut r =
                std::fs::File::open(work.join(format!("{k:04}")).join(format!("{name}.rows")))?;
            std::io::copy(&mut r, &mut f)?;
        }
        f.flush()?;
    }
    let num = |x: &str| x.parse::<u64>().map_err(std::io::Error::other);
    for k in 0..n_chunks {
        let d = work.join(format!("{k:04}"));
        for line in std::fs::read_to_string(d.join("tally.csv"))?
            .lines()
            .skip(1)
        {
            let v: Vec<u64> = line.split(',').map(num).collect::<Result<_, _>>()?;
            let t = &mut tally[v[0] as usize];
            t.n += v[1];
            t.a_won += v[2];
            t.first_won += v[3];
            t.banned += v[4];
            t.sum_na += v[5];
            t.sum_nb += v[6];
            t.more_won += v[7];
            t.unequal += v[8];
        }
        for line in std::fs::read_to_string(d.join("sources.csv"))?
            .lines()
            .skip(1)
        {
            let v: Vec<u64> = line.split(',').map(num).collect::<Result<_, _>>()?;
            for j in 0..4 {
                sources[v[0] as usize][v[1] as usize][j] += v[j + 2];
            }
        }
    }
    let mut summary = open("draft_summary.csv", DRAFT_SUMMARY_HEADER)?;
    for ((_, ctx, _, mu), t) in groups.iter().zip(&tally) {
        let n = t.n.max(1) as f64;
        writeln!(
            summary,
            "{},{},{}_vs_{},{},{},{},{:.6},{:.6},{:.6},{:.6},{:.6},{},{}",
            ctx.arm.name,
            ctx.format.name,
            mu.a,
            mu.b,
            mu.a,
            mu.b,
            t.n,
            t.a_won as f64 / n,
            t.first_won as f64 / n,
            t.sum_na as f64 / n,
            t.sum_nb as f64 / n,
            t.banned as f64 / n,
            if t.unequal > 0 {
                format!("{:.6}", t.more_won as f64 / t.unequal as f64)
            } else {
                "NA".into()
            },
            t.unequal
        )?;
    }
    summary.flush()?;
    let mut src = open("value_sources.csv", SOURCES_HEADER)?;
    for (ai, arm) in cfg.arms.iter().enumerate() {
        let mut all = [0u64; 4];
        for (k, c) in sources[ai].iter().enumerate() {
            writeln!(src, "{},{k},{},{},{},{}", arm.name, c[0], c[1], c[2], c[3])?;
            for j in 0..4 {
                all[j] += c[j];
            }
        }
        writeln!(
            src,
            "{},all,{},{},{},{}",
            arm.name, all[0], all[1], all[2], all[3]
        )?;
    }
    src.flush()?;
    if chunks.is_none() {
        std::fs::remove_dir_all(&work)?;
        std::fs::remove_dir_all(&tdir)?;
    }
    Ok(races)
}

/// Seed-index ranges of a draft config (A6b S-29), from `seed_offset`: value-table races (map rank x race) and draft
/// races (match x race; shared on purpose by every arm, format and matchup). Map rank is the order of course_set_id.
pub fn seed_domains(cfg: &DraftConfig) -> Vec<(String, u64, u64)> {
    let v = cfg.value_table.replicates as u64
        * cfg.maps.len() as u64
        * cfg.value_table.races_per_map as u64;
    let d = cfg.matches as u64 * cfg.rules.max_races as u64;
    let mut ds: Vec<(String, u64)> = vec![("value_table".into(), v), ("draft_races".into(), d)];
    if let Some(st) = &cfg.study {
        ds.extend(st.domain_sizes(cfg));
    }
    if let Some(o) = &cfg.stat_override {
        ds.push((
            "std_stamina".into(),
            cfg.maps.len() as u64 * Style::ALL.len() as u64 * o.solver.reps as u64,
        ));
    }
    if let Some(n) = &cfg.next {
        ds.extend(n.domain_sizes(cfg));
    }
    let refs: Vec<(&str, u64)> = ds.iter().map(|(n, x)| (n.as_str(), *x)).collect();
    run::seed_ranges(cfg.seed_offset, &refs)
}

fn map_rank(cfg: &DraftConfig, m: usize) -> u64 {
    let id = cfg.maps[m].course_set_id;
    cfg.maps.iter().filter(|c| c.course_set_id < id).count() as u64
}

/// Key of value-table race `r` on map `m` of replicate `rep`. Replicates are laid out one after another, so each
/// independently trained table draws from disjoint seeds.
pub fn value_seed_key(cfg: &DraftConfig, rep: u32, m: usize, r: u32) -> u64 {
    let per_rep = cfg.maps.len() as u64 * cfg.value_table.races_per_map as u64;
    run::alloc_key(
        cfg.base_seed,
        cfg.seed_offset
            + rep as u64 * per_rep
            + map_rank(cfg, m) * cfg.value_table.races_per_map as u64
            + r as u64,
    )
}

/// HP-recovery ability: `ability_type` 9 with a positive value on the runner itself (`target_type` 1).
pub fn is_recovery(a: &crate::data::master::SkillAbilityData) -> bool {
    a.ability_type == 9 && a.float_ability_value > 0 && a.target_type == 1
}

/// Ids of skills with an HP-recovery ability (era-effective table).
pub fn recovery_skill_ids(data: &GameData) -> std::collections::BTreeSet<i32> {
    data.skills
        .iter()
        .filter(|(_, s)| {
            s.details
                .iter()
                .any(|d| d.abilities.iter().any(is_recovery))
        })
        .map(|(&id, _)| id)
        .collect()
}

/// Heal value left on each HP-recovery ability by `without_recovery`: 1 / 10,000 of max HP (about 0.2 HP), kept
/// positive so the engine still counts the skill as a heal (`activate_heal_skill_count`), which skills such as
/// 110061 (`activate_count_heal>=3`) and 110041 (`activate_count_heal>=1`) need to trigger (Codex, PR 14).
pub const RECOVERY_OFF_VALUE: i32 = 1;

/// The same data with every HP-recovery ability cut to `RECOVERY_OFF_VALUE` (Sean, 2026-12-16: recovery-off check).
/// Skills still trigger, keep their other abilities and still count as heals, so RNG draws, paired seeds and
/// heal-count conditions are unchanged; only the HP is (almost entirely) gone.
pub fn without_recovery(data: &GameData) -> GameData {
    let mut d = data.clone();
    for s in d
        .skills
        .values_mut()
        .chain(d.master.skill_data.values_mut())
    {
        for det in s.details.iter_mut() {
            for a in det.abilities.iter_mut() {
                if is_recovery(a) {
                    a.float_ability_value = RECOVERY_OFF_VALUE;
                }
            }
        }
    }
    d
}

/// One solved cell of the standardized arm's stamina table.
#[derive(Clone, Debug)]
pub struct StdStaminaRow {
    pub course_set_id: i32,
    pub map: String,
    pub style: Style,
    /// None: no candidate up to `max` met the target (the table then uses `max`, flagged).
    pub stamina: Option<i32>,
    pub share: f64,
    pub n: u64,
}

/// Probe Umas for the solver field: per style, the first roster outfits (roster order) that have a build for it,
/// distinct across the field. Runaway slots use Runaway-capable outfits.
fn std_probe_field(cfg: &DraftConfig) -> Result<Vec<(usize, Style)>, String> {
    let want = [
        (Style::Runaway, 1usize),
        (Style::Front, 2),
        (Style::Pace, 3),
        (Style::Late, 2),
        (Style::End, 2),
    ];
    let mut used = std::collections::HashSet::new();
    let mut field = Vec::new();
    for (st, n) in want {
        let mut got = 0;
        for (i, u) in cfg.roster.iter().enumerate() {
            if got == n {
                break;
            }
            if u.builds.contains_key(&st) && used.insert(u.card_id) {
                field.push((i, st));
                got += 1;
            }
        }
        if got < n {
            return Err(format!(
                "std-stamina: roster has too few {} builds",
                st.name()
            ));
        }
    }
    Ok(field)
}

/// Solves `stat_override.stamina` (see `StdSolver`). Seeds: domain `std_stamina`, per (map rank, style, rep), the same
/// for every candidate (common random numbers).
pub fn solve_std_stamina(
    cfg: &DraftConfig,
    data: &GameData,
    threads: usize,
) -> Result<Vec<StdStaminaRow>, String> {
    let o = cfg.stat_override.as_ref().ok_or("no stat_override block")?;
    let sv = &o.solver;
    let field = std_probe_field(cfg)?;
    let start = seed_domains(cfg)
        .into_iter()
        .find(|(n, _, _)| n == "std_stamina")
        .map(|(_, s, _)| s)
        .ok_or("no std_stamina seed domain")?;
    let jobs: Vec<(usize, Style)> = (0..cfg.maps.len())
        .flat_map(|m| Style::ALL.map(|s| (m, s)))
        .collect();
    let ns = Style::ALL.len() as u64;
    let mut out = Vec::new();
    crate::draft::experiment::ordered_parallel(
        jobs.len(),
        threads,
        |j| {
            let (m, style) = jobs[j];
            let map = &cfg.maps[m];
            let (cat, dirt) = map_class(data, map);
            let mut last = (0.0, 0u64);
            let mut cand = sv.min;
            while cand <= sv.max {
                let (mut ok, mut n) = (0u64, 0u64);
                for rep in 0..sv.reps {
                    let idx = (map_rank(cfg, m) * ns + style as u64) * sv.reps as u64 + rep as u64;
                    let key = run::alloc_key(cfg.base_seed, start + idx);
                    let mut slots = Vec::new();
                    for (k, &(ui, st)) in field.iter().enumerate() {
                        let u = &cfg.roster[ui];
                        let line = o.stats[&st];
                        let mut b = u.builds[&st].clone();
                        b.speed = line[0];
                        b.pow = line[1];
                        b.guts = line[2];
                        b.wiz = line[3];
                        b.stamina = if st == style { cand } else { sv.others_stamina };
                        // Probes are A on this map's distance and surface and in their style, so the table depends
                        // only on course and style, not on which roster outfits fill the probe field.
                        b.proper_distance[cat] = APTITUDE_A;
                        b.proper_ground[dirt as usize] = APTITUDE_A;
                        b.proper_running_style = [APTITUDE_A; 4];
                        b.skills.retain(|x| {
                            st == Style::Runaway && x.id == crate::draft::config::RUNAWAY_SKILL_ID
                        });
                        let mut probe = u.clone();
                        probe.builds.insert(st, b);
                        slots.push(run::SlotSpec {
                            team: if k % 2 == 0 { Team::A } else { Team::B },
                            style: st,
                            input: probe.horse_input(st, cfg.motivation, true),
                        });
                    }
                    let setup = run::build_race_slots(cfg.race_type, map, slots, key);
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
                    return StdStaminaRow {
                        course_set_id: map.course_set_id,
                        map: map.name.clone(),
                        style,
                        stamina: Some(cand),
                        share,
                        n,
                    };
                }
                cand += sv.step;
            }
            StdStaminaRow {
                course_set_id: map.course_set_id,
                map: map.name.clone(),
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

/// Key of race `k` of match `m` (draft races).
pub fn draft_seed_key(cfg: &DraftConfig, m: u32, k: usize) -> u64 {
    let start = cfg.seed_offset
        + cfg.value_table.replicates as u64
            * cfg.maps.len() as u64
            * cfg.value_table.races_per_map as u64;
    run::alloc_key(
        cfg.base_seed,
        start + m as u64 * cfg.rules.max_races as u64 + k as u64,
    )
}

/// Races a run simulates at most.
pub fn plan(cfg: &DraftConfig) -> u64 {
    let arms = cfg.arms.len() as u64;
    arms * (cfg.value_table.replicates as u64
        * cfg.maps.len() as u64
        * cfg.value_table.races_per_map as u64
        + cfg.formats.len() as u64
            * cfg.matchups.len() as u64
            * cfg.matches as u64
            * cfg.rules.max_races as u64)
}
