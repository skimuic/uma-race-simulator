//! Horse AI: its state and creation. The around-horse scan is in [`around`]; the AI's per-frame order is in
//! [`crate::sim::tick`].

pub mod around;
pub mod compete_fight;
pub mod compete_top;
pub mod lane;
pub mod order;
pub mod overtake;
pub mod pacemaker;
pub mod position_keep;
pub mod temptation;

use crate::sim::ai::around::{AroundHorses, MAX_HORSES, Visibility};
use crate::sim::ai::lane::{ActiveLanePlanner, FixedLane, LanePlanner};
use crate::sim::ai::overtake::OvertakeTargets;
use crate::sim::ai::position_keep::PositionKeep;
use crate::sim::ai::temptation::Temptation;
use crate::sim::defs::last_spurt_calc_result;
use crate::sim::horse::Horse;
use crate::sim::physics::conserve_power::ConservePower;
use crate::sim::physics::speed::{BaseTargetSpeeds, TargetSpeed, target_speed_with_skill};
use crate::sim::race::Race;

/// Per-horse AI state. References to other horses (`block_horse`, `near_horses`, the overtake list, ...) are
/// indices into `around_horses`.
#[derive(Clone, Debug, Default)]
pub struct Ai {
    pub target_speed: f32,
    pub target_lane: f32,
    pub after_goal_time: f32,
    pub around_horses: AroundHorses,
    pub block_horse: Option<usize>,
    pub block_horse_in: Option<usize>,
    pub block_horse_out: Option<usize>,
    pub is_around_horse_initialized: bool,
    pub in_lane_space: f32,
    pub out_lane_space: f32,
    pub overtake_cool_down_time: f32,
    pub is_down_slope_accel_mode: bool,
    pub down_slope_accel_check_sec: f32,
    pub position_keep: PositionKeep,
    pub temptation: Temptation,
    pub overtake_targets: OvertakeTargets,
    /// Bit j set while horse j has this horse in its `overtake_targets`.
    pub overtake_targeted_by: u32,
    pub active_lane_planner: ActiveLanePlanner,
    /// Null when the course has no first move-lane point.
    pub lane_planner: LanePlanner,
    pub after_goal_lane: FixedLane,
    pub base_target_speeds: BaseTargetSpeeds,
    pub target_speed_calc: TargetSpeed,
    pub visibility: Visibility,
    pub conserve_power: ConservePower,
    pub is_force_speed_down_by_lane: bool,
    pub is_req_calc_last_spurt: bool,
    pub is_force_in_move_enable: bool,
    pub last_spurt_calc_count: i32,
    /// A `defs::last_spurt_calc_result` value.
    pub last_spurt_calc_result: i32,
    pub last_spurt_target_speed: f32,
    pub last_spurt_start_distance: f32,
    pub is_last_spurt_by_distance_requested: bool,
    pub is_surround_out: bool,
    pub is_surround_ahead: bool,
    pub is_surround_behind: bool,
    /// Indices into `around_horses`; the first `near_horse_count` are valid.
    pub near_horses: Vec<usize>,
    pub near_horse_count: i32,
}

/// Field-wide copies of the per-horse facts one horse's AI reads about the others, indexed by horse (perf: a few
/// cache lines instead of one per horse and fact). [`refresh_live`] copies them before the horse-update loop; inside
/// it, each write to the horse's own field also writes here, so later horses see earlier horses' new values.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub distance: [f32; MAX_HORSES],
    pub lane_distance: [f32; MAX_HORSES],
    /// `distance` / `lane_distance` before the loop: the positions every around-horse scan of this frame saw.
    pub scan_distance: [f32; MAX_HORSES],
    pub scan_lane_distance: [f32; MAX_HORSES],
    pub last_speed: [f32; MAX_HORSES],
    /// `target_speed_with_skill` (skill modifiers only change outside the horse-update loop).
    pub target_speed_with_skill: [f32; MAX_HORSES],
    /// Bit j: horse j has a front blocker (set by the scan, before the loop).
    pub blocked: u32,
    /// `lane::crowd_masks` per horse: (frame stamp, in mask, out mask) over horse indices; stamp 0 = empty.
    pub crowd: [std::cell::Cell<(u32, u32, u32)>; MAX_HORSES],
}

/// Fills `field.live` from every horse.
pub fn refresh_live(race: &mut Race) {
    let l = &mut race.field.live;
    l.blocked = 0;
    for (j, h) in race.horses.iter().enumerate() {
        l.distance[j] = h.distance;
        l.lane_distance[j] = h.lane_distance;
        l.last_speed[j] = h.last_speed;
        l.target_speed_with_skill[j] = target_speed_with_skill(h);
        l.blocked |= (h.ai.block_horse.is_some() as u32) << j;
    }
    l.scan_distance = l.distance;
    l.scan_lane_distance = l.lane_distance;
}

/// Creation order is load-bearing (the target-speed calculator draws RNG).
pub fn create_ai(race: &mut Race, i: usize) {
    race.horses[i].ai = Ai {
        last_spurt_calc_result: last_spurt_calc_result::FALSE,
        last_spurt_start_distance: -1.0,
        ..Default::default()
    };
    let around = AroundHorses::new(i, race.horses.len());
    race.horses[i].ai.around_horses = around;
    let c = PositionKeep::new(race, i);
    race.horses[i].ai.position_keep = c;
    let c = Temptation::new();
    race.horses[i].ai.temptation = c;
    let c = LanePlanner::new(race, i);
    race.horses[i].ai.lane_planner = c;
    let c = TargetSpeed::new(race, i); // RNG
    race.horses[i].ai.target_speed_calc = c;
    let n_around = race.horses[i].ai.around_horses.len();
    race.horses[i].ai.visibility = Visibility {
        visible_horses: vec![0; n_around],
        visible_horse_count: 0,
    };
    let c = BaseTargetSpeeds::new(race);
    race.horses[i].ai.base_target_speeds = c;
    let h = &mut race.horses[i];
    h.ai.target_speed = h.last_speed;
    h.ai.target_lane = h.lane_distance;
    h.ai.active_lane_planner = ActiveLanePlanner::Race;
    h.ai.near_horses = vec![0; n_around];
}

/// Time since the goal; switches `active_lane_planner` to OverRun after 1 s.
pub fn update_after_goal_time(race: &mut Race, i: usize, dt: f32) {
    let h = &mut race.horses[i];
    if h.is_finished {
        let old = h.ai.after_goal_time;
        h.ai.after_goal_time = dt + old;
        if 1.0 > old && h.ai.after_goal_time >= 1.0 {
            h.ai.active_lane_planner = ActiveLanePlanner::AfterGoal;
        }
    }
}

/// At least 1 s past the goal.
pub fn is_over_run_speed_down_mode(h: &Horse) -> bool {
    h.ai.after_goal_time >= 1.0
}
