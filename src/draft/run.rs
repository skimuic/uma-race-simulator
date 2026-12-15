//! Building and running one 5v5 race, and the per-runner record it yields.

use crate::api::{HorseInput, RaceInput, span_kind};
use crate::data::GameData;
use crate::draft::config::{Builds, Comp, Config, CourseSpec, SpotStruggleEntry, Style};
use crate::draft::rules::{Rules, Team};
use crate::sim::defs::RunningStyleEx;

/// SplitMix64 step: the harness's only source of randomness outside the engine (seeds and gate draws).
pub fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Seed stream tags, so race-mode and match-mode seeds never collide.
pub const TAG_RACE: u64 = 0x5241_4345; // "RACE"
pub const TAG_MATCH: u64 = 0x4D41_5443; // "MATC"
pub const TAG_STAMINA: u64 = 0x5354_414D; // "STAM"

/// A 64-bit race key from the base seed and up to three indices. It does not depend on the comps or the arm, so every
/// cell sees the same races: comparisons between comps are seed-paired.
pub fn race_key(base: u64, tag: u64, a: u64, b: u64, c: u64) -> u64 {
    let mut h = splitmix64(base ^ splitmix64(tag));
    for x in [a, b, c] {
        h = splitmix64(h ^ x);
    }
    h
}

/// The engine seed for a race key: a non-negative i32 (the game's System.Random seed).
pub fn engine_seed(key: u64) -> i32 {
    (key >> 33) as i32 & 0x7FFF_FFFF
}

/// Gate draw: `gate_of_slot[s]` = 0-based gate of slot s (slots 0..n/2 team A, then team B). Fisher-Yates driven by
/// SplitMix64 from the race key, so it is the same for every comp pair on that key.
pub fn gate_of_slot(key: u64, n: usize) -> Vec<usize> {
    let mut perm: Vec<usize> = (0..n).collect();
    let mut s = splitmix64(key ^ 0x4741_5445); // "GATE"
    for i in (1..n).rev() {
        s = splitmix64(s);
        let j = (s % (i as u64 + 1)) as usize;
        perm.swap(i, j);
    }
    perm
}

/// One race ready to run, with the slot bookkeeping.
#[derive(Clone, Debug)]
pub struct RaceSetup {
    pub input: RaceInput,
    pub key: u64,
    pub team_of_slot: Vec<Team>,
    pub style_of_slot: Vec<Style>,
    pub gate_of_slot: Vec<usize>,
}

pub fn build_race(cfg: &Config, course: &CourseSpec, a: Comp, b: Comp, key: u64) -> RaceSetup {
    build_race_with(&cfg.builds, cfg.race_type, course, a, b, key, |_, _| None)
}

/// `stamina(team, style)` overrides a slot's stamina (the stamina solver).
pub fn build_race_with(
    builds: &Builds,
    race_type: i32,
    course: &CourseSpec,
    a: Comp,
    b: Comp,
    key: u64,
    stamina: impl Fn(Team, Style) -> Option<i32>,
) -> RaceSetup {
    let mut slots = Vec::new();
    for (t, c) in [(Team::A, a), (Team::B, b)] {
        for s in c.slots() {
            let mut input = builds.get(s).horse_input(s, &course.name);
            if let Some(st) = stamina(t, s) {
                input.stamina = st;
            }
            slots.push(SlotSpec { team: t, style: s, input });
        }
    }
    build_race_slots(race_type, course, slots, key)
}

/// One runner to place: its team, role and engine input (gate fields are filled in by the gate draw).
#[derive(Clone, Debug)]
pub struct SlotSpec {
    pub team: Team,
    pub style: Style,
    pub input: HorseInput,
}

/// A race from explicit slots (team A's first, then team B's). Gates are drawn from `key`.
pub fn build_race_slots(race_type: i32, course: &CourseSpec, slots: Vec<SlotSpec>, key: u64) -> RaceSetup {
    let n = slots.len();
    let gates = gate_of_slot(key, n);
    let mut horses = vec![HorseInput::default(); n];
    let mut team_of_slot = Vec::with_capacity(n);
    let mut style_of_slot = Vec::with_capacity(n);
    for (slot, sp) in slots.into_iter().enumerate() {
        team_of_slot.push(sp.team);
        style_of_slot.push(sp.style);
        let g = gates[slot];
        let mut h = sp.input;
        // Popularity = gate (1-based): no favourite.
        h.popularity = g as i32 + 1;
        h.frame_order = g as i32 + 1;
        horses[g] = h;
    }
    let input = RaceInput {
        random_seed: engine_seed(key),
        course_set_id: course.course_set_id,
        ground_condition: course.ground_condition,
        weather: course.weather,
        season: course.season,
        time: course.time,
        race_type,
        horses,
        race_instance_id: course.race_instance_id,
    };
    RaceSetup { input, key, team_of_slot, style_of_slot, gate_of_slot: gates }
}

/// One runner's result in one race.
#[derive(Clone, Debug, PartialEq)]
pub struct RunnerResult {
    pub team: Team,
    pub slot: usize,
    pub style: Style,
    /// Whether the engine runs it as Oonige (must equal `style == Runaway`).
    pub engine_oonige: bool,
    /// 1-based.
    pub gate: usize,
    /// 1-based finishing place.
    pub place: i32,
    pub points: i32,
    pub finish_time: f32,
    pub hp_at_goal: f32,
    pub max_hp: f32,
    pub hp_empty: bool,
    /// `defs::last_spurt_calc_result` (1 = full spurt with HP to spare, 2 = spurt at a reduced plan, 4/8 = none).
    pub last_spurt_result: i32,
    pub spot_struggle_count: i32,
    pub spot_struggle_time: f32,
    pub rushed_time: f32,
    pub start_delay: f32,
}

impl RunnerResult {
    /// Reached its last spurt at full speed (enough HP for the maximal plan).
    pub fn full_spurt(&self) -> bool {
        self.last_spurt_result == crate::sim::defs::last_spurt_calc_result::TRUE_EXCEED_NEED_MAX_HP
    }
}

/// Game data for a run, with the spot struggle entry gap set. Returns the gap in use.
pub fn apply_spot_struggle(data: &mut GameData, entry: SpotStruggleEntry) -> f32 {
    let g = entry.gap(data.param.CompeteTop.DistanceGap1);
    data.param.CompeteTop.DistanceGap1 = g;
    g
}

/// Runs the race; results in slot order.
pub fn run_race(data: &GameData, rules: &Rules, setup: &RaceSetup) -> Vec<RunnerResult> {
    let mut race = crate::sim::race::init(&setup.input, data);
    crate::sim::tick::run(&mut race);
    let n = setup.style_of_slot.len();
    let mut spot = vec![0f32; n];
    let mut rushed = vec![0f32; n];
    for s in &race.recorder.spans {
        let d = s.end - s.start;
        match s.kind {
            span_kind::SPOT_STRUGGLE => spot[s.horse] += d,
            span_kind::RUSHED => rushed[s.horse] += d,
            _ => {}
        }
    }
    let places: Vec<i32> = (0..n).map(|slot| race.horses[setup.gate_of_slot[slot]].finish_order + 1).collect();
    (0..n)
        .map(|slot| {
            let g = setup.gate_of_slot[slot];
            let h = &race.horses[g];
            let r = &race.recorder.results[g];
            RunnerResult {
                team: setup.team_of_slot[slot],
                slot,
                style: setup.style_of_slot[slot],
                engine_oonige: h.horse_data.running_style_ex == RunningStyleEx::Oonige,
                gate: g + 1,
                place: places[slot],
                points: rules.points_for_place(places[slot]),
                finish_time: r.finish_time_scaled,
                hp_at_goal: h.hp,
                max_hp: h.max_hp,
                hp_empty: h.is_hp_empty_on_race,
                last_spurt_result: h.ai.last_spurt_calc_result,
                spot_struggle_count: h.compete_top_count,
                spot_struggle_time: spot[g],
                rushed_time: rushed[g],
                start_delay: r.start_delay_time,
            }
        })
        .collect()
}

/// Team points of a race from its runner results.
pub fn team_points(rows: &[RunnerResult]) -> [i32; 2] {
    let mut p = [0; 2];
    for r in rows {
        p[r.team.index()] += r.points;
    }
    p
}
