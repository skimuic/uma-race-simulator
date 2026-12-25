//! Building and running one 5v5 race, and the per-runner record it yields.

use crate::api::{HorseInput, RaceInput, span_kind};
use crate::data::GameData;
use crate::draft::config::{
    Builds, Comp, Config, Counterfactual, CourseSpec, SpotStruggleEntry, Style,
};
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
pub const TAG_POPULARITY: u64 = 0x504F_5055; // "POPU"

/// A 64-bit race key from the base seed and up to three indices. It does not depend on the comps or the arm, so every
/// cell sees the same races: comparisons between comps are seed-paired.
pub fn race_key(base: u64, tag: u64, a: u64, b: u64, c: u64) -> u64 {
    let mut h = splitmix64(base ^ splitmix64(tag));
    for x in [a, b, c] {
        h = splitmix64(h ^ x);
    }
    h
}

/// Fixed key of the engine-seed permutation (A6b S-29). It is the same for every config and stage, so disjoint
/// `seed_offset` ranges give disjoint engine seeds across stages.
pub const SEED_PERMUTATION_KEY: u64 = 0x5255_4E41_5741_5931; // "RUNAWAY1"

fn feistel32(x: u32) -> u32 {
    let (mut l, mut r) = (x >> 16, x & 0xFFFF);
    for round in 0..4u64 {
        let f = (splitmix64(SEED_PERMUTATION_KEY ^ (round << 32) ^ r as u64) & 0xFFFF) as u32;
        (l, r) = (r, l ^ f);
    }
    (l << 16) | r
}

/// A keyed bijection of [0, 2^31): a 4-round Feistel permutation of u32, cycle-walked into the 31-bit range.
pub fn permute31(i: u64) -> i32 {
    assert!(i < 1 << 31, "seed index {i} is past 2^31");
    let mut x = i as u32;
    loop {
        x = feistel32(x);
        if x < 1 << 31 {
            return x as i32;
        }
    }
}

/// A race key for allocated seed index `index` (A6b S-29): the top 31 bits are `permute31(index)`, so
/// `engine_seed` of distinct indices never collide; the low 33 bits are a hash of (base, index) for gates and
/// popularity.
pub fn alloc_key(base: u64, index: u64) -> u64 {
    let low = splitmix64(base ^ splitmix64(index ^ 0x4741_5445)) & ((1 << 33) - 1);
    ((permute31(index) as u64) << 33) | low
}

/// Seed-index ranges of a config: (domain, first index, size). Ranges are laid out from `offset` in order.
pub fn seed_ranges(offset: u64, domains: &[(&str, u64)]) -> Vec<(String, u64, u64)> {
    let mut at = offset;
    domains
        .iter()
        .map(|&(d, n)| {
            let r = (d.to_string(), at, n);
            at += n;
            r
        })
        .collect()
}

/// Every skill id must exist in the engine data (A6b S-20): the Dec 14 replays that diverge all hold skills the
/// 2026-12-02 data lacks (Daiichi Ruby's unique, 202542), and an unknown skill silently changes the RNG draws.
pub fn check_skills_known<'a>(
    data: &GameData,
    skills: impl IntoIterator<Item = (&'a str, i32)>,
) -> Result<(), String> {
    let mut bad: Vec<String> = skills
        .into_iter()
        .filter(|(_, id)| !data.master.skill_data.contains_key(id))
        .map(|(who, id)| format!("{who}: {id}"))
        .collect();
    bad.sort();
    bad.dedup();
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "skills unknown to the engine data: {}",
            bad.join(", ")
        ))
    }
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
    /// None: the game's shared RNG. Some(salts by gate): per-horse RNG streams (analysis mode, A5-02).
    pub rng_salts: Option<Vec<u64>>,
}

impl RaceSetup {
    /// Switch to per-horse RNG streams, salt 0 for every horse.
    pub fn per_horse_rng(mut self) -> RaceSetup {
        self.rng_salts = Some(vec![0; self.input.horses.len()]);
        self
    }
}

pub fn build_race(cfg: &Config, course: &CourseSpec, a: Comp, b: Comp, key: u64) -> RaceSetup {
    let s = build_race_with(&cfg.builds, cfg.race_type, course, a, b, key, |_, _| None);
    match cfg.rng_mode {
        crate::draft::config::RngMode::Shared => s,
        crate::draft::config::RngMode::PerHorse => s.per_horse_rng(),
    }
}

/// A P1 counterfactual of `build_race` (A5-03): same key, slots, gates and popularity; only Runaway slots change.
/// All-slot kinds change every Runaway slot; single-slot kinds change only slot `target` (which must be a Runaway
/// slot), and every other slot is left exactly as in `Base` (A6b S-07). Skill kinds remove exactly skill 202051
/// (asserted: nothing else differs).
pub fn build_counterfactual(
    cfg: &Config,
    course: &CourseSpec,
    a: Comp,
    b: Comp,
    key: u64,
    kind: Counterfactual,
    target: Option<usize>,
) -> RaceSetup {
    let mut s = build_race(cfg, course, a, b, key);
    assert_eq!(
        kind.single_slot(),
        target.is_some(),
        "{kind:?} with target {target:?}"
    );
    if let Some(t) = target {
        assert_eq!(
            s.style_of_slot[t],
            Style::Runaway,
            "target slot {t} is not a Runaway"
        );
    }
    for slot in 0..s.style_of_slot.len() {
        if s.style_of_slot[slot] != Style::Runaway || target.is_some_and(|t| t != slot) {
            continue;
        }
        let g = s.gate_of_slot[slot];
        let old = s.input.horses[g].clone();
        let new = match kind {
            Counterfactual::Base => continue,
            Counterfactual::SkillOnlyAll | Counterfactual::SkillOnlySlot => {
                let n = crate::draft::config::without_runaway_skill(&old);
                assert_eq!(n.skills.len() + 1, old.skills.len());
                n
            }
            Counterfactual::FrontBuildAll | Counterfactual::FrontBuildSlot => cfg
                .builds
                .get(Style::Front)
                .horse_input(Style::Front, &course.name),
        };
        let h = &mut s.input.horses[g];
        let (pop, frame) = (h.popularity, h.frame_order);
        *h = new;
        h.popularity = pop;
        h.frame_order = frame;
    }
    s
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
            slots.push(SlotSpec {
                team: t,
                style: s,
                input,
            });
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
pub fn build_race_slots(
    race_type: i32,
    course: &CourseSpec,
    slots: Vec<SlotSpec>,
    key: u64,
) -> RaceSetup {
    let n = slots.len();
    let gates = gate_of_slot(key, n);
    let pops = gate_of_slot(splitmix64(key ^ TAG_POPULARITY), n);
    let mut horses = vec![HorseInput::default(); n];
    let mut team_of_slot = Vec::with_capacity(n);
    let mut style_of_slot = Vec::with_capacity(n);
    for (slot, sp) in slots.into_iter().enumerate() {
        team_of_slot.push(sp.team);
        style_of_slot.push(sp.style);
        let g = gates[slot];
        let mut h = sp.input;
        // Popularity: an independent seeded permutation (A5-16), so popularity-conditioned skills do not follow the gate.
        h.popularity = pops[slot] as i32 + 1;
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
    RaceSetup {
        input,
        key,
        team_of_slot,
        style_of_slot,
        gate_of_slot: gates,
        rng_salts: None,
    }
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
    pub pacing: Pacing,
}

/// Position keeping of one runner, and where it was at two moments of the race.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pacing {
    /// Metres run in pace-up mode, and in the stronger mode that starts when a style that belongs behind is ahead.
    pub pace_up_m: f32,
    pub pace_up_ex_m: f32,
    /// Metres run in pace-down mode.
    pub pace_down_m: f32,
    /// Distance run at a fixed clock time, `MARK_SHARE` of the course at 20 m/s: compares races with the same seed.
    pub at_mark: f32,
    /// Metres behind the leader when the leader starts the last third.
    pub behind_leader: f32,
}

/// About where position keeping ends (section 10 of 24).
const MARK_SHARE: f32 = 10.0 / 24.0;

/// Distance of horse `h` at time `t`, between the two recorded frames around it.
fn distance_at(frames: &[crate::api::Frame], h: usize, t: f32) -> f32 {
    let i = frames.partition_point(|f| f.time < t);
    let Some(b) = frames.get(i) else {
        return frames.last().map_or(0.0, |f| f.horses[h].distance);
    };
    if i == 0 {
        return b.horses[h].distance;
    }
    let a = &frames[i - 1];
    let x = if b.time > a.time {
        (t - a.time) / (b.time - a.time)
    } else {
        1.0
    };
    a.horses[h].distance + x * (b.horses[h].distance - a.horses[h].distance)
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
/// A timed event of one runner (A5-13): a mode span (`span_kind` name) or a skill effect (`skill`, with its id).
#[derive(Clone, Debug, PartialEq)]
pub struct RaceEvent {
    pub slot: usize,
    pub kind: &'static str,
    pub skill_id: i32,
    pub start: f32,
    /// None: still running at the end of the race.
    pub end: Option<f32>,
}

const SPAN_NAMES: [&str; span_kind::COUNT] = [
    "duel",
    "spot_struggle",
    "rushed",
    "blocked",
    "conserve_power",
    "downhill",
    "speed_up",
    "overtake",
    "pace_up",
    "pace_down",
    "pace_up_ex",
];

pub fn run_race(data: &GameData, rules: &Rules, setup: &RaceSetup) -> Vec<RunnerResult> {
    run_race_full(data, rules, setup, false).0
}

thread_local! {
    static LAST_DRAW_LOG: std::cell::RefCell<Option<Vec<crate::rng::DrawRecord>>> = const { std::cell::RefCell::new(None) };
}

/// Runs a race with every RNG draw logged (A6b S-09): results plus the draw records.
pub fn run_race_logged(
    data: &GameData,
    rules: &Rules,
    setup: &RaceSetup,
) -> (Vec<RunnerResult>, Vec<crate::rng::DrawRecord>) {
    crate::rng::set_draw_logging(true);
    let res = run_race(data, rules, setup);
    crate::rng::set_draw_logging(false);
    let log = LAST_DRAW_LOG
        .with(|c| c.borrow_mut().take())
        .unwrap_or_default();
    (res, log)
}

/// `run_race`, plus every runner's mode spans and skill effects when `events` is set.
pub fn run_race_full(
    data: &GameData,
    rules: &Rules,
    setup: &RaceSetup,
    events: bool,
) -> (Vec<RunnerResult>, Vec<RaceEvent>) {
    let mut race = match &setup.rng_salts {
        None => crate::sim::race::init(&setup.input, data),
        Some(salts) => crate::sim::race::init_per_horse_rng(&setup.input, data, salts),
    };
    crate::sim::tick::run(&mut race);
    if let Some(log) = race.rng.log.take() {
        LAST_DRAW_LOG.with(|c| *c.borrow_mut() = Some(log));
    }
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
    let frames = &race.recorder.frames;
    let mark = race.info.phase_distances.course_distance * MARK_SHARE / 20.0;
    let late = race.info.phase_distances.course_distance * 2.0 / 3.0;
    let lead = |f: &crate::api::Frame| f.horses.iter().fold(0f32, |x, h| x.max(h.distance));
    let late_frame = frames.iter().find(|f| lead(f) >= late).or(frames.last());
    let mut pacing: Vec<Pacing> = (0..n)
        .map(|h| Pacing {
            at_mark: distance_at(frames, h, mark),
            behind_leader: late_frame.map_or(0.0, |f| lead(f) - f.horses[h].distance),
            ..Default::default()
        })
        .collect();
    for s in &race.recorder.spans {
        let p = &mut pacing[s.horse];
        let to = match s.kind {
            span_kind::PACE_UP => &mut p.pace_up_m,
            span_kind::PACE_UP_EX => &mut p.pace_up_ex_m,
            span_kind::PACE_DOWN => &mut p.pace_down_m,
            _ => continue,
        };
        *to += distance_at(frames, s.horse, s.end) - distance_at(frames, s.horse, s.start);
    }
    let places: Vec<i32> = (0..n)
        .map(|slot| race.horses[setup.gate_of_slot[slot]].finish_order + 1)
        .collect();
    let mut ev = Vec::new();
    if events {
        let mut slot_of_gate = vec![0; n];
        for (slot, &g) in setup.gate_of_slot.iter().enumerate() {
            slot_of_gate[g] = slot;
        }
        for s in &race.recorder.spans {
            ev.push(RaceEvent {
                slot: slot_of_gate[s.horse],
                kind: SPAN_NAMES[s.kind as usize],
                skill_id: 0,
                start: s.start,
                end: Some(s.end),
            });
        }
        for s in &race.recorder.skill_spans {
            ev.push(RaceEvent {
                slot: slot_of_gate[s.horse],
                kind: "skill",
                skill_id: s.skill_id,
                start: s.start,
                end: s.end,
            });
        }
        ev.sort_by(|a, b| {
            a.slot
                .cmp(&b.slot)
                .then(a.start.total_cmp(&b.start))
                .then(a.kind.cmp(b.kind))
                .then(a.skill_id.cmp(&b.skill_id))
        });
    }
    let res = (0..n)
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
                pacing: pacing[g],
            }
        })
        .collect();
    (res, ev)
}

/// Team points of a race from its runner results.
pub fn team_points(rows: &[RunnerResult]) -> [i32; 2] {
    let mut p = [0; 2];
    for r in rows {
        p[r.team.index()] += r.points;
    }
    p
}

/// `std::fs::rename`, retried for a few seconds on "access denied": on Windows a virus scanner or indexer can hold a
/// freshly written file open for a moment, which makes renaming it (or its directory) fail with os error 5.
pub fn rename_retry(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    let mut tries = 0;
    loop {
        match std::fs::rename(from, to) {
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && tries < 40 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            r => {
                return r.map_err(|e| {
                    std::io::Error::new(
                        e.kind(),
                        format!("rename {} -> {}: {e}", from.display(), to.display()),
                    )
                });
            }
        }
    }
}
