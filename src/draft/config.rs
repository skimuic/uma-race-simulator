//! Experiment configuration (JSON) and the pieces it names: styles, team compositions, builds, courses.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::api::{HorseInput, SkillInput};
use crate::draft::rules::Rules;

/// The Runaway skill (RunningStyleExOonige ability) in current Global data.
pub const RUNAWAY_SKILL_ID: i32 = 202051;

/// The five lineup roles, in slot order. A Runaway is a Front Runner (Nige) with the Runaway skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Style {
    Runaway,
    Front,
    Pace,
    Late,
    End,
}

impl Style {
    pub const ALL: [Style; 5] = [
        Style::Runaway,
        Style::Front,
        Style::Pace,
        Style::Late,
        Style::End,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Style::Runaway => "runaway",
            Style::Front => "front",
            Style::Pace => "pace",
            Style::Late => "late",
            Style::End => "end",
        }
    }

    /// Engine running style: 1 Nige, 2 Senko, 3 Sashi, 4 Oikomi.
    pub fn engine_running_style(self) -> i32 {
        match self {
            Style::Runaway | Style::Front => 1,
            Style::Pace => 2,
            Style::Late => 3,
            Style::End => 4,
        }
    }

    pub fn letter(self) -> char {
        match self {
            Style::Runaway => 'R',
            Style::Front => 'F',
            Style::Pace => 'P',
            Style::Late => 'L',
            Style::End => 'E',
        }
    }
}

/// A team's style mix: counts of [Runaway, Front, Pace, Late, End].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Comp(pub [u8; 5]);

impl Comp {
    pub fn size(self) -> usize {
        self.0.iter().map(|&c| c as usize).sum()
    }
    pub fn runaways(self) -> u8 {
        self.0[0]
    }
    /// Slot styles in slot order (Runaways first, then Front, Pace, Late, End). `with_runaway_as_front` turns the last
    /// Runaway slot (index R-1) into a Front and keeps every slot's index, so a paired comparison keeps every runner's
    /// gate (A5-15: it is slot 0 only when R = 1).
    pub fn slots(self) -> Vec<Style> {
        Style::ALL
            .iter()
            .zip(self.0)
            .flat_map(|(&s, c)| std::iter::repeat_n(s, c as usize))
            .collect()
    }
    /// The same comp with one Runaway replaced by a Front (the Runaway marginal-value counterfactual).
    pub fn with_runaway_as_front(self) -> Option<Comp> {
        (self.0[0] > 0).then(|| {
            let mut c = self.0;
            c[0] -= 1;
            c[1] += 1;
            Comp(c)
        })
    }
    /// "R1F1P1L1E1".
    pub fn code(self) -> String {
        Style::ALL
            .iter()
            .zip(self.0)
            .map(|(s, c)| format!("{}{}", s.letter(), c))
            .collect()
    }
    pub fn parse(s: &str) -> Result<Comp, String> {
        let b = s.as_bytes();
        if b.len() != 10 {
            return Err(format!("bad comp {s:?}, want like R1F1P1L1E1"));
        }
        let mut c = [0u8; 5];
        for (k, st) in Style::ALL.iter().enumerate() {
            if b[2 * k] as char != st.letter() || !b[2 * k + 1].is_ascii_digit() {
                return Err(format!("bad comp {s:?}, want like R1F1P1L1E1"));
            }
            c[k] = b[2 * k + 1] - b'0';
        }
        Ok(Comp(c))
    }

    /// Every comp of `team_size` runners with at most `max_runaways` Runaways, in `code()` order of the count array
    /// (lexicographic on [R, F, P, L, E]).
    pub fn enumerate(team_size: usize, max_runaways: usize) -> Vec<Comp> {
        let mut out = Vec::new();
        let n = team_size as u8;
        for r in 0..=n.min(max_runaways as u8) {
            for f in 0..=n - r {
                for p in 0..=n - r - f {
                    for l in 0..=n - r - f - p {
                        out.push(Comp([r, f, p, l, n - r - f - p - l]));
                    }
                }
            }
        }
        out
    }
}

impl std::fmt::Display for Comp {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.code())
    }
}

/// Which comps a side uses: every legal one, or a list of codes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CompSel {
    /// "all"
    Keyword(String),
    List(Vec<String>),
}

impl CompSel {
    /// The selected comps that the arm allows, de-duplicated, in enumeration order.
    pub fn resolve(&self, team_size: usize, max_runaways: usize) -> Result<Vec<Comp>, String> {
        let all = Comp::enumerate(team_size, max_runaways);
        match self {
            CompSel::Keyword(k) if k == "all" => Ok(all),
            CompSel::Keyword(k) => Err(format!(
                "unknown comp selector {k:?} (use \"all\" or a list)"
            )),
            CompSel::List(l) => {
                let mut want = Vec::new();
                for s in l {
                    let c = Comp::parse(s)?;
                    if c.size() != team_size {
                        return Err(format!(
                            "comp {s} has {} runners, team_size is {team_size}",
                            c.size()
                        ));
                    }
                    want.push(c);
                }
                Ok(all.into_iter().filter(|c| want.contains(c)).collect())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillSpec {
    pub id: i32,
    #[serde(default = "one")]
    pub level: i32,
}

fn one() -> i32 {
    1
}

/// One runner build. Stats are raw (before the >1200 halving), as in `HorseInput`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub chara_id: i32,
    pub card_id: i32,
    pub speed: i32,
    /// Default stamina; `stamina_by_course` overrides it per course name.
    pub stamina: i32,
    #[serde(default)]
    pub stamina_by_course: BTreeMap<String, i32>,
    pub pow: i32,
    pub guts: i32,
    pub wiz: i32,
    /// 1 (worst) ..= 5 (best).
    pub motivation: i32,
    /// Grades 1 (G) ..= 8 (S): [short, mile, middle, long].
    pub proper_distance: [i32; 4],
    /// [nige, senko, sashi, oikomi].
    pub proper_running_style: [i32; 4],
    /// [turf, dirt].
    pub proper_ground: [i32; 2],
    #[serde(default)]
    pub skills: Vec<SkillSpec>,
}

impl Build {
    pub fn stamina_on(&self, course: &str) -> i32 {
        self.stamina_by_course
            .get(course)
            .copied()
            .unwrap_or(self.stamina)
    }

    /// The engine input for this build in `style` on `course`. A Runaway gets the Runaway skill appended when its
    /// skill list doesn't hold it; a Front never gets it (validation rejects a Front build that holds it).
    pub fn horse_input(&self, style: Style, course: &str) -> HorseInput {
        let mut skills: Vec<SkillInput> = self
            .skills
            .iter()
            .map(|s| SkillInput {
                skill_id: s.id,
                level: s.level,
            })
            .collect();
        if style == Style::Runaway && !skills.iter().any(|s| s.skill_id == RUNAWAY_SKILL_ID) {
            skills.push(SkillInput {
                skill_id: RUNAWAY_SKILL_ID,
                level: 1,
            });
        }
        HorseInput {
            chara_id: self.chara_id,
            card_id: self.card_id,
            speed: self.speed,
            stamina: self.stamina_on(course),
            pow: self.pow,
            guts: self.guts,
            wiz: self.wiz,
            running_style: style.engine_running_style(),
            motivation: self.motivation,
            proper_distance: self.proper_distance,
            proper_running_style: self.proper_running_style,
            proper_ground: self.proper_ground,
            skills,
            // Player horses: non-zero viewer id (the dense recording window near the goal).
            viewer_id: 1,
            rarity: 3,
            talent_level: 5,
            final_grade: 1,
            ..Default::default()
        }
    }
}

/// P1 skill-only counterfactual (A5-03): the same engine input with exactly the Runaway skill removed. The engine then
/// runs the horse as a plain Front Runner (Nige without ability type 6); every other field is unchanged.
pub fn without_runaway_skill(input: &HorseInput) -> HorseInput {
    let mut out = input.clone();
    out.skills.retain(|s| s.skill_id != RUNAWAY_SKILL_ID);
    out
}

/// The P1 counterfactuals run in the composition experiment (A5-03, DESIGN P1). The third P1 counterfactual, the best
/// legal non-Runaway alternative, is a character-level choice and comes from the draft sim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Counterfactual {
    /// The race as configured (Runaway slots run the Runaway build).
    Base,
    /// Every Runaway slot keeps its exact input minus skill 202051 (all-slot; "skill_only" is accepted).
    #[serde(rename = "skill_only_all", alias = "skill_only")]
    SkillOnlyAll,
    /// Every Runaway slot gets the configured Front build (all-slot; "front_build" is accepted).
    #[serde(rename = "front_build_all", alias = "front_build")]
    FrontBuildAll,
    /// One Runaway slot at a time loses skill 202051; one race per Runaway slot, the others unchanged (A6b S-07).
    SkillOnlySlot,
    /// One Runaway slot at a time gets the Front build; one race per Runaway slot (A6b S-07).
    FrontBuildSlot,
}

impl Counterfactual {
    /// Whether the kind changes one slot per race (else all Runaway slots, or none for `Base`).
    pub fn single_slot(self) -> bool {
        matches!(
            self,
            Counterfactual::SkillOnlySlot | Counterfactual::FrontBuildSlot
        )
    }
}

/// Paired P1 counterfactual races: every open-arm cell with at least one Runaway, `reps` seeds, each seed run once per
/// kind with the same key (gates, popularity, seed).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CounterfactualBlock {
    pub reps: u32,
    pub kinds: Vec<Counterfactual>,
}

/// RNG engine mode. `shared` is the game (bit-exact with replays). `per_horse` gives every horse its own stream so a
/// change to one horse does not shift other horses' draws (A5-02); it is not the game and is reported as a sensitivity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RngMode {
    #[default]
    Shared,
    PerHorse,
}

/// P2 controlled RNG interventions (A5-02, DESIGN P2): every open-arm cell with at least one Runaway, `reps` seeds; each
/// race is run in per-horse RNG mode once as is (variant 0) and `variants` more times with only the Runaway horses'
/// streams re-salted (variant j = salt j). Other horses keep their streams, so outcome changes come from Runaway draws
/// and their knock-on effects.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RngInterventionBlock {
    pub reps: u32,
    pub variants: u32,
    /// Write every RNG draw of these races to rng_draws.csv (A6b S-09; large, use on a sample).
    #[serde(default)]
    pub draw_log: bool,
}

/// Match-level P2 (A6b S-11): for every open-arm match cell with a Runaway, `matches` baseline matches in per-horse
/// RNG mode, each rerun `variants` times with only the Runaways' streams re-salted. The keys of all `max_races` races
/// are fixed in advance (the `matches` block's keys), and every trajectory is played and stopped at the target on
/// its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchRngInterventionBlock {
    pub matches: u32,
    pub variants: u32,
}

/// Builds per style.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Builds {
    pub runaway: Build,
    pub front: Build,
    pub pace: Build,
    pub late: Build,
    pub end: Build,
}

impl Builds {
    pub fn get(&self, s: Style) -> &Build {
        match s {
            Style::Runaway => &self.runaway,
            Style::Front => &self.front,
            Style::Pace => &self.pace,
            Style::Late => &self.late,
            Style::End => &self.end,
        }
    }
}

/// A course with its race conditions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CourseSpec {
    /// Label used in output and in `stamina_by_course` / `course_order`.
    pub name: String,
    /// `race_course_set.id`.
    pub course_set_id: i32,
    /// `race_instance.id` (race grade / date conditions for skills).
    pub race_instance_id: i32,
    /// 1 Good, 2 Soft, 3 Heavy, 4 Bad.
    pub ground_condition: i32,
    /// 1 Sunny, 2 Cloudy, 3 Rainy, 4 Snow.
    pub weather: i32,
    /// 1 Spring .. 4 Winter, 5 Cherry blossom.
    pub season: i32,
    /// 1 Morning .. 4 Night.
    pub time: i32,
}

/// One arm of the experiment: which comps are legal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arm {
    pub name: String,
    /// Global Runaway ban: no runner may use the Runaway skill (0 Runaways per team).
    #[serde(default)]
    pub runaway_ban: bool,
    /// Without the ban there is no limit (default: the whole team).
    #[serde(default)]
    pub max_runaways_per_team: Option<usize>,
    /// Cap on Runaways in one race, both teams together. Drafter uniqueness is per costume ID and the Global
    /// roster has one costume per Runaway Uma, so a match can hold at most as many Runaways as there are Runaway
    /// costumes (Drafter audit 2026-12-15: 3 in the Nov 22-24 pool, 4 now). Default: no cap.
    #[serde(default)]
    pub max_runaways_per_race: Option<usize>,
}

impl Arm {
    pub fn max_runaways(&self, team_size: usize) -> usize {
        if self.runaway_ban {
            0
        } else {
            self.max_runaways_per_team
                .unwrap_or(team_size)
                .min(team_size)
        }
    }
    /// Whether a pairing of comps fits the per-race cap.
    pub fn pair_ok(&self, a: Comp, b: Comp) -> bool {
        self.max_runaways_per_race
            .map_or(true, |m| (a.0[0] + b.0[0]) as usize <= m)
    }
}

/// Single races: every (arm, comp A, comp B, course) cell, `reps` paired seeds each.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RaceBlock {
    pub reps: u32,
    /// Also write `race_events.csv`: every runner's mode spans (pace up, spot struggle, ...) and skill effects (A5-13).
    #[serde(default)]
    pub events: bool,
}

/// Matches: every (arm, comp A, comp B) cell, `count` matches each, races on `course_order` until decided.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchBlock {
    pub count: u32,
    /// Course names, one per race in play order (at least `rules.max_races`).
    pub course_order: Vec<String>,
}

/// Spot struggle (位置取り争い) entry distance gap. The game data (`CompeteTop.DistanceGap1`) has 3.75 m; the
/// community mechanics doc says 5 m. Which one the game uses is under review, so it is a switch.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpotStruggleEntry {
    /// `race_paramdefine.json` as extracted (3.75 m in current data).
    #[default]
    GameData,
    /// 3.75 m.
    M3_75,
    /// 5 m.
    M5,
}

impl SpotStruggleEntry {
    pub fn parse(s: &str) -> Result<SpotStruggleEntry, String> {
        match s {
            "game_data" | "data" => Ok(SpotStruggleEntry::GameData),
            "3.75" | "3.75m" | "m3_75" => Ok(SpotStruggleEntry::M3_75),
            "5" | "5m" | "5.0" | "m5" => Ok(SpotStruggleEntry::M5),
            _ => Err(format!(
                "bad spot struggle entry {s:?}: game_data, 3.75 or 5"
            )),
        }
    }
    /// The entry gap to use, given the game data's value.
    pub fn gap(self, game_data: f32) -> f32 {
        match self {
            SpotStruggleEntry::GameData => game_data,
            SpotStruggleEntry::M3_75 => 3.75,
            SpotStruggleEntry::M5 => 5.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StaminaSolver {
    /// Comps of both teams while solving (every other runner at `others_stamina`).
    pub field: String,
    pub others_stamina: i32,
    /// Races per candidate stamina.
    pub reps: u32,
    /// Share of races that must reach full spurt without running out of HP (DESIGN.md: 0.9).
    pub target_share: f64,
    pub min: i32,
    pub max: i32,
    pub step: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Short run label, written into every output file.
    pub label: String,
    /// Game data description for the header, e.g. "2026-12-02 Global".
    pub data_label: String,
    /// Skill era, "YYYYMMDD" (DataEra::for_date); None = current data. The "Then" meta arm sets this.
    #[serde(default)]
    pub era_date: Option<String>,
    #[serde(default)]
    pub rules: Rules,
    /// Engine race type (skill conditions); 8 = Room match.
    #[serde(default = "room_match")]
    pub race_type: i32,
    pub base_seed: u64,
    /// First engine-seed index of this config (A6b S-29). Stages that must not share seeds (screen, confirmation,
    /// value tables, ...) get disjoint ranges; `draft5v5 seeds` checks them.
    #[serde(default)]
    pub seed_offset: u64,
    #[serde(default)]
    pub spot_struggle_entry: SpotStruggleEntry,
    pub courses: Vec<CourseSpec>,
    pub builds: Builds,
    pub arms: Vec<Arm>,
    /// Team A's comps.
    pub compositions: CompSel,
    /// Team B's comps.
    pub opponents: CompSel,
    #[serde(default)]
    pub races: Option<RaceBlock>,
    #[serde(default)]
    pub matches: Option<MatchBlock>,
    #[serde(default)]
    pub stamina_solver: Option<StaminaSolver>,
    /// Engine RNG for `races` and `matches` (default: the game's shared RNG).
    #[serde(default)]
    pub rng_mode: RngMode,
    #[serde(default)]
    pub counterfactuals: Option<CounterfactualBlock>,
    #[serde(default)]
    pub rng_interventions: Option<RngInterventionBlock>,
    #[serde(default)]
    pub match_rng_interventions: Option<MatchRngInterventionBlock>,
}

fn room_match() -> i32 {
    8
}

impl Config {
    pub fn from_json(s: &str) -> Result<Config, String> {
        let c: Config = serde_json::from_str(s).map_err(|e| format!("config: {e}"))?;
        c.validate()?;
        Ok(c)
    }

    pub fn validate(&self) -> Result<(), String> {
        self.rules.validate()?;
        if self.courses.is_empty() {
            return Err("no courses".into());
        }
        let mut names = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        for c in &self.courses {
            if !names.insert(&c.name) {
                return Err(format!("duplicate course name {:?}", c.name));
            }
            // Seeds are keyed by course_set_id (stable across config order, A6b S-29), so it must be unique.
            if !ids.insert(c.course_set_id) {
                return Err(format!(
                    "duplicate course_set_id {} ({:?})",
                    c.course_set_id, c.name
                ));
            }
        }
        if self.arms.is_empty() {
            return Err("no arms".into());
        }
        for s in Style::ALL {
            let b = self.builds.get(s);
            let has_runaway = b.skills.iter().any(|k| k.id == RUNAWAY_SKILL_ID);
            if s != Style::Runaway && has_runaway {
                return Err(format!(
                    "{} build holds the Runaway skill {RUNAWAY_SKILL_ID}",
                    s.name()
                ));
            }
            for name in b.stamina_by_course.keys() {
                if !names.contains(name) {
                    return Err(format!(
                        "{} build: stamina_by_course names unknown course {name:?}",
                        s.name()
                    ));
                }
            }
        }
        if let Some(m) = &self.matches {
            if m.course_order.len() < self.rules.max_races {
                return Err(format!(
                    "matches.course_order has {} courses, need {}",
                    m.course_order.len(),
                    self.rules.max_races
                ));
            }
            for n in &m.course_order {
                if !names.contains(n) {
                    return Err(format!("matches.course_order names unknown course {n:?}"));
                }
            }
        }
        if let Some(sv) = &self.stamina_solver {
            if sv.reps == 0 || !(sv.target_share > 0.0 && sv.target_share <= 1.0) {
                return Err("stamina_solver: reps must be > 0 and 0 < target_share <= 1".into());
            }
        }
        if let Some(cf) = &self.counterfactuals {
            if cf.reps == 0 || cf.kinds.is_empty() {
                return Err("counterfactuals: reps and kinds must be non-empty".into());
            }
        }
        if let Some(mi) = &self.match_rng_interventions {
            if mi.matches == 0 || mi.variants == 0 {
                return Err("match_rng_interventions: matches and variants must be > 0".into());
            }
            if self.matches.is_none() {
                return Err("match_rng_interventions needs a matches block (its course_order and match cells)".into());
            }
        }
        if let Some(ri) = &self.rng_interventions {
            if ri.reps == 0 || ri.variants == 0 {
                return Err("rng_interventions: reps and variants must be > 0".into());
            }
        }
        for c in &self.courses {
            check_csv_safe(&c.name)?;
        }
        for a in &self.arms {
            check_csv_safe(&a.name)?;
        }
        check_csv_safe(&self.label)?;
        if self.races.is_none()
            && self.matches.is_none()
            && self.stamina_solver.is_none()
            && self.counterfactuals.is_none()
            && self.rng_interventions.is_none()
        {
            return Err("nothing to run: set races, matches, stamina_solver, counterfactuals or rng_interventions".into());
        }
        Ok(())
    }

    pub fn course(&self, name: &str) -> Option<(usize, &CourseSpec)> {
        self.courses
            .iter()
            .enumerate()
            .find(|(_, c)| c.name == name)
    }
}

/// Names go into CSV cells unescaped: reject commas, quotes and line breaks (A5-17).
pub fn check_csv_safe(name: &str) -> Result<(), String> {
    if name.is_empty() || name.contains([',', '"', '\n', '\r']) {
        return Err(format!(
            "name {name:?} must be non-empty and hold no comma, quote or line break"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerate_counts() {
        // Compositions of 5 into 5 parts: C(9,4) = 126; without Runaway: C(8,3) = 56.
        assert_eq!(Comp::enumerate(5, 5).len(), 126);
        assert_eq!(Comp::enumerate(5, 0).len(), 56);
        let all = Comp::enumerate(5, 5);
        assert!(all.iter().all(|c| c.size() == 5));
        let mut d = all.clone();
        d.dedup();
        assert_eq!(d.len(), 126);
        // Every Runaway count 0..=5 appears.
        for r in 0..=5 {
            assert!(all.iter().any(|c| c.runaways() == r));
        }
        assert!(all.contains(&Comp([5, 0, 0, 0, 0])));
        assert!(Comp::enumerate(5, 2).iter().all(|c| c.runaways() <= 2));
    }

    #[test]
    fn comp_code_round_trip_and_slots() {
        let c = Comp([2, 1, 0, 1, 1]);
        assert_eq!(c.code(), "R2F1P0L1E1");
        assert_eq!(Comp::parse("R2F1P0L1E1").unwrap(), c);
        assert!(Comp::parse("F1R2P0L1E1").is_err());
        assert!(Comp::parse("R2F1P0L1").is_err());
        assert_eq!(
            c.slots(),
            vec![
                Style::Runaway,
                Style::Runaway,
                Style::Front,
                Style::Late,
                Style::End
            ]
        );
    }

    #[test]
    fn runaway_to_front_keeps_slot_indices() {
        let c = Comp([2, 1, 0, 1, 1]);
        let f = c.with_runaway_as_front().unwrap();
        assert_eq!(f, Comp([1, 2, 0, 1, 1]));
        let (a, b) = (c.slots(), f.slots());
        // Only one slot changes, from Runaway to Front.
        let diff: Vec<_> = a
            .iter()
            .zip(&b)
            .enumerate()
            .filter(|(_, (x, y))| x != y)
            .collect();
        assert_eq!(diff.len(), 1);
        assert_eq!(diff[0].1, (&Style::Runaway, &Style::Front));
        assert!(Comp([0, 2, 1, 1, 1]).with_runaway_as_front().is_none());
    }

    #[test]
    fn arm_limits() {
        let ban = Arm {
            name: "ban".into(),
            runaway_ban: true,
            max_runaways_per_team: Some(5),
            max_runaways_per_race: None,
        };
        assert_eq!(ban.max_runaways(5), 0);
        let open = Arm {
            name: "open".into(),
            runaway_ban: false,
            max_runaways_per_team: None,
            max_runaways_per_race: Some(4),
        };
        assert_eq!(open.max_runaways(5), 5);
        let c = |x: &str| Comp::parse(x).unwrap();
        assert!(open.pair_ok(c("R2F1P1L1E0"), c("R2F0P1L1E1")));
        assert!(!open.pair_ok(c("R3F1P1L0E0"), c("R2F0P1L1E1")));
        let sel = CompSel::List(vec!["R1F1P1L1E1".into(), "R0F2P1L1E1".into()]);
        assert_eq!(sel.resolve(5, 0).unwrap(), vec![Comp([0, 2, 1, 1, 1])]);
        assert_eq!(sel.resolve(5, 5).unwrap().len(), 2);
        assert!(
            CompSel::List(vec!["R1F1P1L1E0".into()])
                .resolve(5, 5)
                .is_err()
        );
    }

    #[test]
    fn spot_struggle_switch() {
        assert_eq!(SpotStruggleEntry::parse("5").unwrap().gap(3.75), 5.0);
        assert_eq!(SpotStruggleEntry::parse("3.75").unwrap().gap(5.0), 3.75);
        assert_eq!(
            SpotStruggleEntry::parse("game_data").unwrap().gap(3.75),
            3.75
        );
        assert!(SpotStruggleEntry::parse("4").is_err());
    }
}
