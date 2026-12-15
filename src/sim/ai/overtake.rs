//! Overtake targets: who a horse is trying to pass, the overtake cooldown, and the overtake-target timers.

use crate::sim::ai::Ai;
use crate::sim::ai::lane;
use crate::sim::horse::Horse;
use crate::sim::physics::speed::target_speed_with_skill;
use crate::sim::race::Race;

/// The horses this horse is trying to overtake. The list persists between frames.
#[derive(Clone, Debug, Default)]
pub struct OvertakeTargets {
    /// Indices into the owner's `ai.around_horses`, in insertion order.
    pub targets: Vec<usize>,
}

/// Refreshes the overtake targets. While there are targets the cooldown is held full; once they are gone it runs
/// down, and on expiry forces one target-lane re-check. Runs after the goal too.
pub fn update_overtake(race: &mut Race, i: usize, dt: f32) {
    collect_overtake_target(race, i);
    let cool_down = race.data.param.overTakeCoolDownTime;
    let ai = &mut race.horses[i].ai;
    if ai.overtake_targets.targets.is_empty() {
        if ai.overtake_cool_down_time > 0.0 {
            ai.overtake_cool_down_time -= dt;
            if 0.0 >= ai.overtake_cool_down_time {
                lane::set_force_check_next_lane_one_time(race, i, true);
            }
        }
    } else {
        ai.overtake_cool_down_time = cool_down;
    }
}

/// Adds new visible targets, drops the ones that no longer qualify, and always keeps the front blocker.
fn collect_overtake_target(race: &mut Race, i: usize) {
    // The target test only reads, so each horse is checked once (bit k of `pass` = around horse k qualifies),
    // and dropping the old entries that fail before appending the new ones keeps the same order.
    let owner = &race.horses[i];
    let ai = &owner.ai;
    let old = &ai.overtake_targets.targets;
    let dist_per_speed = race.data.param.overTakeDistPerSpeed;
    let mut my_target = None;
    let vis = &ai.visibility.visible_horses[..ai.visibility.visible_horse_count as usize];
    let (mut checked, mut cand) = (0u32, 0u32);
    for &k in vis {
        checked |= 1 << k;
        cand |= (is_scan_candidate(ai, k, dist_per_speed) as u32) << k;
    }
    let mut pass = 0u32;
    while cand != 0 {
        let k = cand.trailing_zeros() as usize;
        cand &= cand - 1;
        pass |= (check_live(race, owner, k, &mut my_target) as u32) << k;
    }
    let mut check = |k: usize| {
        is_scan_candidate(ai, k, dist_per_speed) && check_live(race, owner, k, &mut my_target)
    };
    // The common case: no targets before or after.
    if old.is_empty() && pass == 0 && ai.block_horse.is_none() {
        return;
    }
    // At most one entry per other horse (bit k of `new_mask` = around horse k listed).
    let mut new = [0usize; 32];
    let (mut n, mut new_mask) = (0, 0u32);
    let mut push = |new: &mut [usize; 32], k: usize| {
        if new_mask >> k & 1 == 0 {
            new_mask |= 1 << k;
            new[n] = k;
            n += 1;
        }
    };
    for &k in old {
        if if checked >> k & 1 != 0 {
            pass >> k & 1 != 0
        } else {
            check(k)
        } {
            push(&mut new, k);
        }
    }
    for &k in vis {
        if pass >> k & 1 != 0 {
            push(&mut new, k);
        }
    }
    if let Some(b) = ai.block_horse {
        push(&mut new, b);
    }
    let new = &new[..n];
    if new == &old[..] {
        return;
    }
    // Both lists are duplicate-free, so the around horses that joined or left are the difference of the sets.
    let mut changed = old.iter().fold(0u32, |m, &k| m | 1 << k) ^ new_mask;
    let mut toggle = [0usize; 32];
    let mut t = 0;
    while changed != 0 {
        toggle[t] = ai.around_horses[changed.trailing_zeros() as usize].info;
        t += 1;
        changed &= changed - 1;
    }
    let list = &mut race.horses[i].ai.overtake_targets.targets;
    list.clear();
    list.extend_from_slice(new);
    for &j in &toggle[..t] {
        race.horses[j].ai.overtake_targeted_by ^= 1 << i;
    }
}

/// The start-of-frame scan part of the overtake-target test for around horse `k`: not more than 1 m behind, and
/// either the front blocker or 1-20 m ahead and caught up with within `dist_per_speed` seconds. Evaluated without
/// branches (the outcome is data dependent and the operands are already loaded).
fn is_scan_candidate(ai: &Ai, k: usize, dist_per_speed: f32) -> bool {
    let a = &ai.around_horses[k];
    let (dg, sg) = (a.distance_gap, a.speed_gap);
    let in_range = !(dg < 1.0) & !(dg > 20.0) & !(sg < 0.0) & !(dg / sg > dist_per_speed);
    !(dg < -1.0) & ((ai.block_horse == Some(k)) | in_range)
}

/// The live part of the overtake-target test for a scan candidate `k`: the other horse is slower than the owner's
/// target speed (its current speed if it is the front blocker or is blocked itself, else its target speed).
/// `my_target` caches the owner's target speed (pure, so computed once, on first use).
fn check_live(race: &Race, owner: &Horse, k: usize, my_target: &mut Option<f32>) -> bool {
    let live = &race.field.live;
    let j = owner.ai.around_horses[k].info;
    let v = if owner.ai.block_horse != Some(k) && live.blocked >> j & 1 == 0 {
        live.target_speed_with_skill[j]
    } else {
        live.last_speed[j]
    };
    v < *my_target.get_or_insert_with(|| target_speed_with_skill(owner))
}

/// How long a horse behind in order has had this horse as an overtake target.
pub fn update_overtake_target_time(race: &mut Race, i: usize, dt: f32) {
    let my_order = race.horses[i].cur_order;
    let mut by = race.horses[i].ai.overtake_targeted_by;
    let mut targeted = false;
    while by != 0 && !targeted {
        let j = by.trailing_zeros() as usize;
        by &= by - 1;
        targeted = my_order < race.horses[j].cur_order;
    }
    let h = &mut race.horses[i];
    if targeted {
        h.overtake_target_continue_time += dt;
    } else {
        h.overtake_target_continue_time = 0.0;
    }
}

/// How long this horse has had any overtake target.
pub fn update_overtake_target_have_time(race: &mut Race, i: usize, dt: f32) {
    let h = &mut race.horses[i];
    if h.ai.overtake_targets.targets.is_empty() {
        h.overtake_target_have_no_order_up_continue_time = 0.0;
        h.overtake_target_have_no_order_down_continue_time = 0.0;
    } else {
        h.overtake_target_have_no_order_up_continue_time += dt;
        h.overtake_target_have_no_order_down_continue_time += dt;
    }
}

/// Has an overtake target.
pub fn is_overtake(h: &Horse) -> bool {
    !h.ai.overtake_targets.targets.is_empty()
}

/// Has an overtake target, or the overtake cooldown is still running.
pub fn is_overtake_or_cool_down(h: &Horse) -> bool {
    is_overtake(h) || h.ai.overtake_cool_down_time > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::ai::around::{
        block_horse_front, snapshot_scan_view, update_around_horses_param,
    };
    use crate::sim::ai::lane::{LanePlanner, RaceLanePlanner};
    use crate::sim::test_util::ai_race;

    fn scan(race: &mut Race) {
        snapshot_scan_view(race);
        for i in 0..race.horses.len() {
            update_around_horses_param(race, i, 0.0666);
        }
        crate::sim::ai::refresh_live(race);
    }

    fn force_check(race: &Race) -> bool {
        let LanePlanner::Race(c) = &race.horses[0].ai.lane_planner else {
            panic!()
        };
        c.is_force_check_next_lane_one_time
    }

    #[test]
    fn collect_and_cool_down() {
        let mut race = ai_race(3);
        for (i, (d, l, v)) in [(100.0, 0.3, 20.0), (105.0, 0.3, 18.0), (130.0, 0.3, 25.0)]
            .into_iter()
            .enumerate()
        {
            race.horses[i].distance = d;
            race.horses[i].lane_distance = l;
            race.horses[i].last_speed = v;
            race.horses[i].ai.target_speed = v;
        }
        race.horses[0].ai.lane_planner = LanePlanner::Race(RaceLanePlanner::default());
        scan(&mut race);
        // Horse 1: 5 m ahead, 2 m/s slower, 5/2 <= 15 → target. Horse 2: 30 m ahead (> 20 m, not visible) → not.
        update_overtake(&mut race, 0, 0.0666);
        let ai = &race.horses[0].ai;
        let list: Vec<usize> = ai
            .overtake_targets
            .targets
            .iter()
            .map(|&k| ai.around_horses[k].info)
            .collect();
        assert_eq!(list, [1]);
        assert_eq!(
            ai.overtake_cool_down_time,
            race.data.param.overTakeCoolDownTime
        );
        update_overtake_target_time(&mut race, 1, 0.0666);
        assert_eq!(race.horses[1].overtake_target_continue_time, 0.0); // horse 0 is not behind horse 1 in order
        race.horses[0].cur_order = 1;
        update_overtake_target_time(&mut race, 1, 0.0666);
        assert_eq!(race.horses[1].overtake_target_continue_time, 0.0666);
        // Target pulls away faster: dropped from the list, cooldown runs down, then one forced lane check.
        race.horses[1].last_speed = 22.0;
        race.horses[1].ai.target_speed = 22.0;
        scan(&mut race);
        let mut frames = 0;
        while !force_check(&race) {
            update_overtake(&mut race, 0, 0.0666);
            assert!(race.horses[0].ai.overtake_targets.targets.is_empty());
            frames += 1;
        }
        assert_eq!(frames, 23); // 1.5 s / 0.0666 s
        assert!(race.horses[0].ai.overtake_cool_down_time <= 0.0);
    }

    #[test]
    fn front_blocker_always_listed() {
        // Front blocker 1 m ahead (gap < 1 m excluded by the speed test only when it is not the blocker).
        let mut race = ai_race(2);
        race.horses[0].distance = 100.0;
        race.horses[1].distance = 100.8;
        race.horses[0].lane_distance = 0.3;
        race.horses[1].lane_distance = 0.3;
        race.horses[0].ai.target_speed = 15.0;
        race.horses[1].last_speed = 20.0; // faster than our target: not a target, but it's the block horse
        scan(&mut race);
        assert_eq!(block_horse_front(&race.horses[0]), Some(1));
        collect_overtake_target(&mut race, 0);
        assert_eq!(race.horses[0].ai.overtake_targets.targets, [0]);
    }
}
