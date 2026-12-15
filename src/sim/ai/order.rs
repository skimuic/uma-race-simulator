//! Race order (who is where in the field) and the per-horse order-change counters.

use crate::sim::field::horse_index_at_order;
use crate::sim::physics::last_spurt;
use crate::sim::race::{DT, Race};

/// Indexed by horse index.
const ORDER_CHANGE_COOLDOWN_SLOTS: usize = 18;

/// One entry of the order array: a horse index and its distance at the last sort.
#[derive(Clone, Copy, Debug, Default)]
pub struct CurOrderInfo {
    pub horse: usize,
    pub distance: f32,
}

/// The field in race order. Persistent: each sort starts from last frame's order.
#[derive(Clone, Debug, Default)]
pub struct Standings {
    pub horse_array_by_order: Vec<CurOrderInfo>,
    /// Order updates with a nonzero dt so far: the clock of the order-change cooldowns.
    tick: u32,
    /// Horses whose `is_order_change_per_frame` may be set.
    flagged: u32,
    /// (cooldown time bits, ticks until it runs out) of the last cooldown time seen.
    cool_down_ticks: Option<(u32, u32)>,
    /// Every horse's `cur_order` is its place in `horse_array_by_order` (true after the first sort).
    synced: bool,
    /// Horses whose `prev_order` differs from `cur_order`.
    moved: u32,
}

impl Standings {
    /// All horses in index order.
    pub fn new(n: usize) -> Self {
        Standings {
            horse_array_by_order: (0..n)
                .map(|horse| CurOrderInfo {
                    horse,
                    distance: 0.0,
                })
                .collect(),
            ..Default::default()
        }
    }
}

/// Re-sorts the field, then updates the order-change counters of the horses that changed place or still carry
/// last frame's change flag (every other horse's update would only clear an already clear flag).
pub fn calc_horse_order(race: &mut Race, dt: f32) {
    debug_assert!(dt == 0.0 || dt == DT);
    let changed = update_horse_order(race);
    let s = &mut race.field.standings;
    if dt != 0.0 {
        s.tick += 1;
    }
    let mut m = changed | std::mem::take(&mut s.flagged);
    while m != 0 {
        let i = m.trailing_zeros() as usize;
        m &= m - 1;
        update_order_change_count(race, i);
    }
}

/// Sorts the field by distance (descending, ties by horse index) and sets each horse's `prev_order` / `cur_order`.
/// Returns the horses whose order changed.
pub fn update_horse_order(race: &mut Race) -> u32 {
    let s = &mut race.field.standings;
    let mut arr = std::mem::take(&mut s.horse_array_by_order);
    // `live.distance` is exact here: only the horse-update loop moves horses.
    for c in arr.iter_mut() {
        c.distance = race.field.live.distance[c.horse];
    }
    // The common case: nobody changed place, so only last frame's movers get `prev_order = cur_order`.
    if s.synced && arr.windows(2).all(|w| cmp_cur_order(&w[0], &w[1]) < 0) {
        let mut m = std::mem::take(&mut s.moved);
        s.horse_array_by_order = arr;
        while m != 0 {
            let j = m.trailing_zeros() as usize;
            m &= m - 1;
            let h = &mut race.horses[j];
            h.prev_order = h.cur_order;
        }
        return 0;
    }
    // The comparison is a strict total order (ties broken by horse index), so every correct sort gives the same
    // permutation as the game's introsort; last frame's order is nearly sorted, which std's sort handles in ~n steps.
    arr.sort_by(|x, y| cmp_cur_order(x, y).cmp(&0));
    let mut changed = 0;
    for (o, c) in arr.iter().enumerate() {
        let h = &mut race.horses[c.horse];
        h.prev_order = h.cur_order;
        h.cur_order = o as i32;
        changed |= ((h.prev_order != h.cur_order) as u32) << c.horse;
    }
    let s = &mut race.field.standings;
    s.horse_array_by_order = arr;
    s.synced = true;
    s.moved = changed;
    changed
}

/// Distance descending (NaN last, as `float.CompareTo`), then horse index ascending.
fn cmp_cur_order(x: &CurOrderInfo, y: &CurOrderInfo) -> i32 {
    if x.distance > y.distance {
        return -1;
    }
    if x.distance < y.distance {
        return 1;
    }
    if x.distance != y.distance {
        if !y.distance.is_nan() {
            return 1;
        }
        if !x.distance.is_nan() {
            return -1;
        }
    }
    (x.horse as i32 - y.horse as i32).signum()
}

/// Counts a horse's overtakes (up) or times overtaken (down), by phase and course situation. Each other horse can
/// be counted again only after a cooldown.
#[derive(Clone, Debug, Default)]
pub struct OrderChangeCounter {
    /// Counts overtakes (true) or times overtaken (false).
    pub is_up: bool,
    pub num_race_horse: i32,
    /// Per other horse (by horse index): the `Standings` tick from which it can be counted again.
    pub count_target_ready_tick: [u32; ORDER_CHANGE_COOLDOWN_SLOTS],
    pub count_cool_down_time: f32,
    pub change_count_phase_start: i32,
    pub change_count_phase_middle: i32,
    pub change_count_phase_end_after: i32,
    pub change_count_corner: i32,
    pub change_count_corner_phase_end_after: i32,
    pub change_count_last_spurt: i32,
    /// Counted from 200 m on.
    pub change_count_distance1: i32,
    pub change_count_final_corner_after: i32,
    pub is_order_change_per_frame: bool,
}

impl OrderChangeCounter {
    pub fn new_up(num_race_horse: i32, count_cool_down_time: f32) -> Self {
        OrderChangeCounter {
            is_up: true,
            num_race_horse,
            count_cool_down_time,
            ..Default::default()
        }
    }

    pub fn new_down(num_race_horse: i32, count_cool_down_time: f32) -> Self {
        OrderChangeCounter {
            is_up: false,
            num_race_horse,
            count_cool_down_time,
            ..Default::default()
        }
    }
}

/// The number of order updates a cooldown of `t` blocks a recount for. A cooldown is set to `t`, then each order
/// update (dt is DT after the first frame) does `t = t - dt`, clamped at 0, and the horse counts again once `0 >= t`.
fn cool_down_ticks(t: f32) -> u32 {
    if t.is_nan() || t == f32::INFINITY {
        return u32::MAX;
    }
    let (mut t, mut n) = (t, 0);
    while !(0.0 >= t) {
        t = t - DT;
        if 0.0 > t {
            t = 0.0;
        }
        n += 1;
    }
    n
}

/// Clears horse `i`'s change flags, then counts this frame's order change, if any: up against the one horse now
/// directly behind, down against the one directly ahead, when that horse is off cooldown. Finished horses keep
/// their counters (and flags) as they are.
fn update_order_change_count(race: &mut Race, i: usize) {
    let h = &race.horses[i];
    if h.is_finished {
        return;
    }
    let (cur, prev) = (h.cur_order, h.prev_order);
    let target = if prev > cur {
        Some((true, horse_index_at_order(race, cur + 1)))
    } else if cur > prev {
        Some((false, horse_index_at_order(race, cur - 1)))
    } else {
        None
    };
    let h = &mut race.horses[i];
    h.order_change_counter_up.is_order_change_per_frame = false;
    h.order_change_counter_down.is_order_change_per_frame = false;
    let Some((is_up, target)) = target else {
        return;
    };
    let target = target as usize;
    let is_last_spurt = last_spurt::is_last_spurt(h);
    let (phase, cur_corner, distance, is_final_corner) =
        (h.phase as i32, h.cur_corner, h.distance, h.is_final_corner);
    let s = &mut race.field.standings;
    let counter = if is_up {
        &mut h.order_change_counter_up
    } else {
        &mut h.order_change_counter_down
    };
    if s.tick < counter.count_target_ready_tick[target] {
        return;
    }
    let bits = counter.count_cool_down_time.to_bits();
    let ticks = match s.cool_down_ticks {
        Some((b, n)) if b == bits => n,
        _ => {
            let n = cool_down_ticks(counter.count_cool_down_time);
            s.cool_down_ticks = Some((bits, n));
            n
        }
    };
    counter.count_target_ready_tick[target] = s.tick.saturating_add(ticks);
    counter.is_order_change_per_frame = true;
    s.flagged |= 1 << i;
    match phase {
        0 => counter.change_count_phase_start += 1,
        1 => counter.change_count_phase_middle += 1,
        2 | 3 => counter.change_count_phase_end_after += 1,
        _ => {}
    }
    if cur_corner != 0 {
        counter.change_count_corner += 1;
        if phase == 2 || phase == 3 {
            counter.change_count_corner_phase_end_after += 1;
        }
    }
    if is_last_spurt {
        counter.change_count_last_spurt += 1;
    }
    if !(200.0 > distance) {
        counter.change_count_distance1 += 1;
    }
    if is_final_corner {
        counter.change_count_final_corner_after += 1;
    }
    if is_up {
        h.overtake_target_have_no_order_up_continue_time = 0.0;
    } else {
        h.overtake_target_have_no_order_down_continue_time = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_and_change_counter() {
        let mut race = crate::sim::test_util::ai_race(3);
        for h in race.horses.iter_mut() {
            h.order_change_counter_up = OrderChangeCounter::new_up(3, 6.0);
            h.order_change_counter_down = OrderChangeCounter::new_down(3, 6.0);
        }
        for (i, d) in [10.0, 20.0, 20.0].into_iter().enumerate() {
            race.horses[i].distance = d;
        }
        crate::sim::ai::refresh_live(&mut race);
        update_horse_order(&mut race);
        let cur: Vec<i32> = race.horses.iter().map(|h| h.cur_order).collect();
        assert_eq!(cur, [2, 0, 1]); // distance desc, index asc on ties
        // horse 0 overtakes horse 2: counted once, then the 6 s cooldown on horse 2 blocks a recount.
        race.horses[0].distance = 21.0;
        race.horses[0].overtake_target_have_no_order_up_continue_time = 3.0;
        crate::sim::ai::refresh_live(&mut race);
        calc_horse_order(&mut race, 0.0666);
        let c = &race.horses[0].order_change_counter_up;
        assert_eq!(
            (
                race.horses[0].cur_order,
                c.change_count_phase_start,
                c.count_target_ready_tick[1]
            ),
            (0, 1, 1 + cool_down_ticks(6.0))
        );
        assert_eq!(cool_down_ticks(6.0), 91); // 6 / 0.0666 = 90.09: the 91st tick reaches 0
        assert_eq!(
            race.horses[0].overtake_target_have_no_order_up_continue_time,
            0.0
        );
        assert_eq!(
            race.horses[1]
                .order_change_counter_down
                .change_count_phase_start,
            1
        );
        race.horses[0].distance = 19.0;
        crate::sim::ai::refresh_live(&mut race);
        calc_horse_order(&mut race, 0.0666);
        race.horses[0].distance = 22.0;
        crate::sim::ai::refresh_live(&mut race);
        calc_horse_order(&mut race, 0.0666);
        assert_eq!(
            race.horses[0]
                .order_change_counter_up
                .change_count_phase_start,
            1
        );
    }
}
