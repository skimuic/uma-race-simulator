//! The around-horse scan (vision, near, blocking, surround, compete-fight candidates), the block and near-horse
//! timers, and the queries on what the scan found.

use crate::data::ParamDefine;
use crate::sim::defs::SkillModifierParam;
use crate::sim::field::horse_by_order;
use crate::sim::horse::Horse;
use crate::sim::race::Race;
use crate::sim::util::max;

/// Lanes of the per-horse scan arrays: the game's maximum of 18 horses, padded to whole 4-lane vectors.
pub const MAX_HORSES: usize = 20;

/// What one horse sees of another, from the start-of-frame scan. One per (observer, other) pair, in other-horse
/// index order, self skipped.
// repr(C): the scan writes `distance_gap..=lane_gap_abs` and `speed_gap..=speed_gap_abs` as one 16- and one 8-byte
// store.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AroundHorse {
    /// Horse index.
    pub info: usize,
    pub distance_gap: f32,
    pub distance_gap_abs: f32,
    pub lane_gap: f32,
    pub lane_gap_abs: f32,
    /// Self - other (sign reversed vs the other gaps).
    pub speed_gap: f32,
    pub speed_gap_abs: f32,
    pub compete_fight_candidate_continue_time: f32,
}

/// One horse's `AroundHorse` list (a slice through `Deref`), stored inline with room for the scan's padded lanes.
#[derive(Clone, Debug, Default)]
pub struct AroundHorses {
    rows: [AroundHorse; MAX_HORSES],
    len: usize,
}

impl AroundHorses {
    pub fn new(owner: usize, horse_num: usize) -> Self {
        assert!(horse_num <= MAX_HORSES, "at most {MAX_HORSES} horses");
        let mut a = AroundHorses {
            len: horse_num - 1,
            ..Default::default()
        };
        for (k, r) in a.rows.iter_mut().enumerate() {
            r.info = k + (k >= owner) as usize;
        }
        a
    }
}

impl std::ops::Deref for AroundHorses {
    type Target = [AroundHorse];
    fn deref(&self) -> &[AroundHorse] {
        &self.rows[..self.len]
    }
}

impl<'a> IntoIterator for &'a AroundHorses {
    type Item = &'a AroundHorse;
    type IntoIter = std::slice::Iter<'a, AroundHorse>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
impl From<Vec<AroundHorse>> for AroundHorses {
    fn from(v: Vec<AroundHorse>) -> Self {
        let mut a = AroundHorses {
            len: v.len(),
            ..Default::default()
        };
        a.rows[..v.len()].copy_from_slice(&v);
        a
    }
}

/// The horses inside the vision cone.
#[derive(Clone, Debug, Default)]
pub struct Visibility {
    /// Indices into `around_horses`; the first `visible_horse_count` are valid.
    pub visible_horses: Vec<usize>,
    pub visible_horse_count: i32,
}

/// What the around-horse scan reads of each horse, by horse index. Past the last horse, distance is +inf (never close)
/// and lane NaN (never in a surround).
#[derive(Clone, Copy, Debug, Default)]
pub struct ScanView {
    pub distance: [f32; MAX_HORSES + 1],
    pub lane_distance: [f32; MAX_HORSES + 1],
    pub last_speed: [f32; MAX_HORSES + 1],
    /// Bit j: horse j is on the final straight.
    pub straight_last: u32,
    /// Horse j's vision depth ([`visible_distance`]).
    pub visible_distance: [f32; MAX_HORSES],
    /// Horse j's f32 vision cone slope: the half-width is `distance_gap * slope + 1/18`. NaN (every lane takes the exact
    /// test) where the reciprocal of the depth would lose precision.
    pub cone_slope: [f32; MAX_HORSES],
}

/// Fills `field.scan_view` from every horse. The fields are only written while horses move, by course events or (the
/// vision depth) by skills and modifier updates, all after the scans, so one copy taken before them is exact for every
/// scan.
pub fn snapshot_scan_view(race: &mut Race) {
    let v = &mut race.field.scan_view;
    v.straight_last = 0;
    for (j, h) in race.horses.iter().enumerate() {
        v.distance[j] = h.distance;
        v.lane_distance[j] = h.lane_distance;
        v.last_speed[j] = h.last_speed;
        v.straight_last |= (is_straight_last(h) as u32) << j;
        let vd = visible_distance(h);
        v.visible_distance[j] = vd;
        v.cone_slope[j] = if (1e-30..=1e30).contains(&vd) {
            1.0 / vd * 0.638888896 * 0.5
        } else {
            f32::NAN
        };
    }
    let n = race.horses.len();
    v.distance[n..].fill(f32::INFINITY);
    v.lane_distance[n..].fill(f32::NAN);
}

/// One observer's view of the other horses, in its around order (horse k below the observer, k + 1 from it on).
struct Others {
    distance: [f32; MAX_HORSES],
    lane_distance: [f32; MAX_HORSES],
    last_speed: [f32; MAX_HORSES],
}

impl Others {
    fn new(v: &ScanView, i: usize) -> Self {
        let other = |a: &[f32; MAX_HORSES + 1]| std::array::from_fn(|k| a[k + (k >= i) as usize]);
        Others {
            distance: other(&v.distance),
            lane_distance: other(&v.lane_distance),
            last_speed: other(&v.last_speed),
        }
    }

    /// From observer `i`'s view to observer `i + 1`'s: only around index `i` changes, to horse `i`.
    fn next(&mut self, v: &ScanView, i: usize) {
        self.distance[i] = v.distance[i];
        self.lane_distance[i] = v.lane_distance[i];
        self.last_speed[i] = v.last_speed[i];
    }
}

/// Set bits, lowest first.
fn bits(mut m: u32) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        (m != 0).then(|| {
            let k = m.trailing_zeros() as usize;
            m &= m - 1;
            k
        })
    })
}

/// Every horse's around-horse scan, in index order, from one start-of-frame snapshot (each scan reads only the
/// snapshot and its own horse, and writes only its own horse).
pub fn update_around_horses(race: &mut Race, dt: f32) {
    snapshot_scan_view(race);
    let p = &race.data.param;
    let k = ScanConsts::new(p);
    let view = &race.field.scan_view;
    let mut o = Others::new(view, 0);
    for (i, h) in race.horses.iter_mut().enumerate() {
        scan(p, &k, &o, view, h, i, dt);
        o.next(view, i);
    }
}

/// One horse's scan; `field.scan_view` must be current (see [`snapshot_scan_view`]).
pub fn update_around_horses_param(race: &mut Race, i: usize, dt: f32) {
    let p = &race.data.param;
    let view = &race.field.scan_view;
    scan(
        p,
        &ScanConsts::new(p),
        &Others::new(view, i),
        view,
        &mut race.horses[i],
        i,
        dt,
    );
}

/// Param-derived values of the scan, as 4-lane vectors.
struct ScanConsts {
    /// Every test but vision needs a distance gap within the largest of their thresholds (any NaN: every pair).
    d_max: v4::F,
    /// Vision and the front block skip horses behind (`distance_gap < 0`, resp. `<= 0`) or further back than the
    /// side-block distance: one distance floor each (`distance_gap < vis_floor`, `distance_gap <= front_floor`).
    vis_floor: v4::F,
    front_floor: v4::F,
    side_d: v4::F,
    side_l: v4::F,
    front_d: v4::F,
    /// The front-block lane tolerance is `front_k * distance_gap + front_l` within `±front_margin` (NaN: unknown).
    front_k: v4::F,
    front_lo: v4::F,
    front_hi: v4::F,
    s_d1: v4::F,
    s_l1: v4::F,
    s_l2: v4::F,
    s_d2: v4::F,
    neg_s_d2: v4::F,
    near_d: v4::F,
    near_l: v4::F,
    cf_d: v4::F,
    cf_l: v4::F,
}

impl ScanConsts {
    fn new(p: &ParamDefine) -> Self {
        use v4::F;
        let (block, s, cf) = (&p.Block, &p.Surrounded, &p.CompeteFight);
        let d_max = [
            s.DistanceGapAbs1,
            s.DistanceGap2,
            p.Near.DistanceThreshold,
            cf.DistanceGap,
            block.FrontBlockDistanceGap,
            block.SideBlockDistanceGap,
        ]
        .into_iter()
        .fold(f32::NEG_INFINITY, |a, x| {
            if x.is_nan() { f32::INFINITY } else { a.max(x) }
        });
        let (fd, fl) = (block.FrontBlockDistanceGap, block.FrontBlockLaneGap);
        let front_k = (-(0.6f32 as f64 / fd as f64) * fl as f64) as f32;
        let margin = fl.abs() * FRONT_MARGIN;
        let neg_side_d = -block.SideBlockDistanceGap;
        ScanConsts {
            d_max: F::splat(d_max),
            vis_floor: F::splat(if neg_side_d > 0.0 { neg_side_d } else { 0.0 }),
            // `x < d` is `x <= ` the float just below `d`.
            front_floor: F::splat(if neg_side_d > 0.0 {
                f32::from_bits(neg_side_d.to_bits() - 1)
            } else {
                0.0
            }),
            side_d: F::splat(block.SideBlockDistanceGap),
            side_l: F::splat(block.SideBlockLaneGap),
            front_d: F::splat(fd),
            front_k: F::splat(front_k),
            front_lo: F::splat(fl - margin),
            front_hi: F::splat(fl + margin),
            s_d1: F::splat(s.DistanceGapAbs1),
            s_l1: F::splat(s.LaneGap1),
            s_l2: F::splat(s.LaneGapAbs2),
            s_d2: F::splat(s.DistanceGap2),
            neg_s_d2: F::splat(-s.DistanceGap2),
            near_d: F::splat(p.Near.DistanceThreshold),
            near_l: F::splat(p.Near.LaneDistanceThreshold),
            cf_d: F::splat(cf.DistanceGap),
            cf_l: F::splat(cf.LaneGap),
        }
    }
}

/// Scans every other horse: gaps, near / visible lists, front and side blockers, lane space,
/// compete-fight candidates and the surround flags. Runs before any horse moves, so it sees start-of-frame positions
/// (read from `view`).
///
/// Every per-pair test is pure, so all pairs are tested at once, 4 lanes at a time, into bit masks (bit k = around
/// index k), and the stateful parts (lists in around order, first / last match wins, running minima) walk the set
/// bits in order.
#[inline(always)]
fn scan(
    p: &ParamDefine,
    k: &ScanConsts,
    o: &Others,
    view: &ScanView,
    h: &mut Horse,
    i: usize,
    dt: f32,
) {
    let vis_dist = view.visible_distance[i];
    let straight_last = view.straight_last;
    let (my_dist, my_lane, my_speed) = (h.distance, h.lane_distance, h.last_speed);
    // Around index k is horse k below i, horse k + 1 from i on.
    let (below, from_i) = ((1u32 << i) - 1, !0u32 << i);
    let len = h.ai.around_horses.len;
    assert!(len < MAX_HORSES);
    let others = (1u32 << len) - 1;
    let straight = if is_straight_last(h) {
        !0
    } else {
        straight_last & below | straight_last >> 1 & from_i
    };
    let rows = &mut h.ai.around_horses.rows;

    let mut m = Masks::default();
    {
        use v4::{F, M};
        let (my_d, my_l, my_s) = (F::splat(my_dist), F::splat(my_lane), F::splat(my_speed));
        let zero = F::splat(0.0);
        let vd = F::splat(vis_dist);
        let vis_a = F::splat(view.cone_slope[i]);
        let (vis_lo, vis_hi) = (
            F::splat(0.111111112 * 0.5 - VIS_MARGIN),
            F::splat(0.111111112 * 0.5 + VIS_MARGIN),
        );
        let (mut sur_out, mut sur_ahead, mut sur_behind) = (M::none(), M::none(), M::none());
        let (mut in_space, mut out_space) = (F::splat(f32::INFINITY), F::splat(f32::INFINITY));
        // Perf: constant chunk starts unroll the loop (constant offsets, no index bookkeeping).
        for c in [0, 4, 8, 12, 16] {
            if c >= len {
                break;
            }
            let dg = F::load(&o.distance, c).sub(my_d);
            let lg = F::load(&o.lane_distance, c).sub(my_l);
            let sg = my_s.sub(F::load(&o.last_speed, c));
            let (dga, lga) = (dg.abs_keep_neg_zero(), lg.abs_keep_neg_zero());
            v4::write_rows(rows, c, [dg, dga, lg, lga], [sg, sg.abs_keep_neg_zero()]);
            let put = |mask: &mut u32, x: M| *mask |= x.bits() << c;
            // Vision: only lane gaps within `VIS_MARGIN` of the f32 cone edge need the exact test.
            let not_vis = dg.lt(k.vis_floor).or(dg.gt(vd));
            let w = dg.mul(vis_a);
            let inside = lga.lt(w.add(vis_lo));
            let decided = inside.or(lga.gt(w.add(vis_hi))).or(not_vis);
            put(&mut m.visible, inside.andnot(not_vis));
            m.visible_maybe |= (!decided.bits() & 15) << c;
            if dga.gt(k.d_max).bits() == 15 {
                continue;
            }
            // Padded lanes (NaN lane) never match.
            sur_out = sur_out.or(dga.le(k.s_d1).and(lg.ge(zero)).and(lg.le(k.s_l1)));
            let lane2 = lga.le(k.s_l2);
            sur_ahead = sur_ahead.or(dg.gt(zero).and(dg.le(k.s_d2)).and(lane2));
            sur_behind = sur_behind.or(dg.lt(zero).and(dg.ge(k.neg_s_d2)).and(lane2));
            m.near |= (!dga.gt(k.near_d).or(lga.gt(k.near_l)).bits() & 15) << c;
            // Compete-fight candidates: close and side by side (and either horse on the final straight, below).
            put(&mut m.cf, lga.le(k.cf_l).andnot(dga.gt(k.cf_d)));
            let front = dg.le(k.front_floor).or(dg.ge(k.front_d));
            // The front-block lane tolerance: only lane gaps within its margin need the exact test.
            let t = dg.mul(k.front_k);
            let front_ok = lga.lt(t.add(k.front_lo));
            put(&mut m.front, front_ok.andnot(front));
            m.front_maybe |= (!front_ok.or(lga.gt(t.add(k.front_hi))).or(front).bits() & 15) << c;
            // 0 > lane_gap_abs never holds; horses further back than the side-block distance fail the distance test.
            let side = lga.gt(zero).andnot(dga.ge(k.side_d).or(lga.ge(k.side_l)));
            let out = lg.gt(zero);
            put(&mut m.side_out, side.and(out));
            put(&mut m.side_in, side.andnot(out));
            // Lane space: the least lane gap of the horses alongside (lane gap > 0, never 0 or NaN, so the order of
            // the minimum does not matter); others take NaN, which `min` skips. Padded lanes (+inf distance) never
            // count.
            let no_space = dga.nlt(k.side_d);
            in_space = lga.or_nan(no_space.or(lg.nlt(zero))).min(in_space);
            out_space = lga.or_nan(no_space.or(zero.nlt(lg))).min(out_space);
        }
        (m.surround_out, m.surround_ahead, m.surround_behind) =
            (sur_out.bits(), sur_ahead.bits(), sur_behind.bits());
        (m.in_space, m.out_space) = (in_space.to_array(), out_space.to_array());
    }

    let ai = &mut h.ai;
    ai.is_around_horse_initialized = true;
    ai.is_surround_out = m.surround_out != 0;
    ai.is_surround_ahead = m.surround_ahead != 0;
    ai.is_surround_behind = m.surround_behind != 0;
    let rows = &ai.around_horses.rows;
    let mut front = m.front & others;
    for k in bits(m.front_maybe & others) {
        front |= (check_front_block(p, rows[k].distance_gap, rows[k].lane_gap_abs) as u32) << k;
    }
    let mut block_horse = None;
    let mut min_front = f32::MAX;
    for k in bits(front) {
        let g = rows[k].distance_gap;
        if min_front > g {
            min_front = g;
            block_horse = Some(k);
        }
    }
    ai.block_horse = block_horse;
    let last = |mask: u32| (mask != 0).then(|| 31 - mask.leading_zeros() as usize);
    (ai.block_horse_in, ai.block_horse_out) = (last(m.side_in & others), last(m.side_out & others));
    let least = |init: f32, lanes: [f32; 4]| {
        lanes
            .into_iter()
            .fold(init, |a, x| if a > x { x } else { a })
    };
    ai.in_lane_space = least(my_lane, m.in_space);
    ai.out_lane_space = least(h.lane_distance_max - my_lane, m.out_space);
    // The near / visible lists are not cleared: only their first `count` entries are ever read.
    let mut n = 0;
    for (slot, k) in ai.near_horses.iter_mut().zip(bits(m.near & others)) {
        *slot = k;
        n += 1;
    }
    ai.near_horse_count = n as i32;
    let mut vis = 0;
    if !(0.0 >= vis_dist) {
        vis = m.visible & others;
        for k in bits(m.visible_maybe & others) {
            vis |= (is_visible(vis_dist, rows[k].distance_gap, rows[k].lane_gap_abs) as u32) << k;
        }
    }
    let mut n = 0;
    for (slot, k) in ai.visibility.visible_horses.iter_mut().zip(bits(vis)) {
        *slot = k;
        n += 1;
    }
    ai.visibility.visible_horse_count = n as i32;
    let rows = &mut ai.around_horses.rows;
    // The list keeps its order: leavers are dropped, stayers' timers run, newcomers are appended in around order. A
    // pair outside the list always has a zero timer (zeroed on leaving, only run while listed).
    let cf_list = &mut h.compete_fight_near;
    let cand = m.cf & straight & others;
    let mut listed = 0u32;
    for &k in cf_list.iter() {
        listed |= 1 << k;
        let t = &mut rows[k].compete_fight_candidate_continue_time;
        *t = if cand >> k & 1 != 0 { dt + *t } else { 0.0 };
    }
    if listed & !cand != 0 {
        cf_list.retain(|&k| cand >> k & 1 != 0);
    }
    cf_list.extend(bits(cand & !listed));
}

/// Per-pair test results of one scan, bit k = around index k.
#[derive(Default)]
struct Masks {
    surround_out: u32,
    surround_ahead: u32,
    surround_behind: u32,
    near: u32,
    cf: u32,
    /// Surely blocking the front.
    front: u32,
    /// In the front-block depth with a lane gap too close to the tolerance to decide in f32.
    front_maybe: u32,
    side_in: u32,
    side_out: u32,
    /// Per lane, the least lane gap of the horses inside / outside within the side-block distance (+inf: none).
    in_space: [f32; 4],
    out_space: [f32; 4],
    /// Surely visible.
    visible: u32,
    /// In the cone's depth with a lane gap too close to its edge to decide in f32.
    visible_maybe: u32,
}
/// The f32 cone half-width (f32 reciprocal of the depth and products) is within 3e-7 of the exact f64-evaluated one.
const VIS_MARGIN: f32 = 1e-6;
/// The f32 front-block lane tolerance is within 1e-6 of the exact one, relative to `FrontBlockLaneGap`.
const FRONT_MARGIN: f32 = 1e-5;

/// 4-lane f32 vectors with IEEE comparisons (false on NaN) giving lane masks.
#[cfg(target_arch = "x86_64")]
mod v4 {
    use super::{AroundHorse, MAX_HORSES};
    use std::arch::x86_64::*;
    use std::mem::offset_of;

    #[derive(Clone, Copy)]
    pub struct F(__m128);
    #[derive(Clone, Copy)]
    pub struct M(__m128);

    // SAFETY (all `unsafe` below): SSE2 is part of the x86_64 baseline; loads and stores go through `&[f32; 4]`.
    impl F {
        #[inline(always)]
        pub fn splat(x: f32) -> F {
            unsafe { F(_mm_set1_ps(x)) }
        }
        #[inline(always)]
        pub fn load(a: &[f32], c: usize) -> F {
            let a: &[f32; 4] = a[c..c + 4].try_into().unwrap();
            unsafe { F(_mm_loadu_ps(a.as_ptr())) }
        }
        #[inline(always)]
        pub fn sub(self, b: F) -> F {
            unsafe { F(_mm_sub_ps(self.0, b.0)) }
        }
        #[inline(always)]
        pub fn add(self, b: F) -> F {
            unsafe { F(_mm_add_ps(self.0, b.0)) }
        }
        #[inline(always)]
        pub fn mul(self, b: F) -> F {
            unsafe { F(_mm_mul_ps(self.0, b.0)) }
        }
        /// `|x|`, but -0.0 and NaN keep their sign (unlike `f32::abs`), as in the game: `-x > x ? -x : x`.
        #[inline(always)]
        pub fn abs_keep_neg_zero(self) -> F {
            unsafe { F(_mm_max_ps(_mm_xor_ps(self.0, _mm_set1_ps(-0.0)), self.0)) }
        }
        #[inline(always)]
        pub fn lt(self, b: F) -> M {
            unsafe { M(_mm_cmplt_ps(self.0, b.0)) }
        }
        #[inline(always)]
        pub fn le(self, b: F) -> M {
            unsafe { M(_mm_cmple_ps(self.0, b.0)) }
        }
        /// `!(self < b)` (true on NaN).
        #[inline(always)]
        pub fn nlt(self, b: F) -> M {
            unsafe { M(_mm_cmpnlt_ps(self.0, b.0)) }
        }
        /// `self < b ? self : b`.
        #[inline(always)]
        pub fn min(self, b: F) -> F {
            unsafe { F(_mm_min_ps(self.0, b.0)) }
        }
        /// NaN in the lanes of `m`.
        #[inline(always)]
        pub fn or_nan(self, m: M) -> F {
            unsafe { F(_mm_or_ps(self.0, m.0)) }
        }
        #[inline(always)]
        pub fn to_array(self) -> [f32; 4] {
            let mut a = [0.0; 4];
            unsafe { _mm_storeu_ps(a.as_mut_ptr(), self.0) };
            a
        }
        #[inline(always)]
        pub fn gt(self, b: F) -> M {
            unsafe { M(_mm_cmpgt_ps(self.0, b.0)) }
        }
        #[inline(always)]
        pub fn ge(self, b: F) -> M {
            unsafe { M(_mm_cmpge_ps(self.0, b.0)) }
        }
    }

    impl M {
        #[inline(always)]
        pub fn none() -> M {
            unsafe { M(_mm_setzero_ps()) }
        }
        #[inline(always)]
        pub fn and(self, b: M) -> M {
            unsafe { M(_mm_and_ps(self.0, b.0)) }
        }
        #[inline(always)]
        pub fn or(self, b: M) -> M {
            unsafe { M(_mm_or_ps(self.0, b.0)) }
        }
        /// `self & !b`.
        #[inline(always)]
        pub fn andnot(self, b: M) -> M {
            unsafe { M(_mm_andnot_ps(b.0, self.0)) }
        }
        #[inline(always)]
        pub fn bits(self) -> u32 {
            unsafe { _mm_movemask_ps(self.0) as u32 }
        }
    }

    /// Writes lanes `c..c + 4` into `rows[c..c + 4]`: `a` → `distance_gap..=lane_gap_abs`,
    /// `b` → `speed_gap..=speed_gap_abs`.
    #[inline(always)]
    pub fn write_rows(rows: &mut [AroundHorse; MAX_HORSES], c: usize, a: [F; 4], b: [F; 2]) {
        let rows: &mut [AroundHorse; 4] = (&mut rows[c..c + 4]).try_into().unwrap();
        unsafe {
            let (t0, t1) = (
                _mm_unpacklo_ps(a[0].0, a[1].0),
                _mm_unpackhi_ps(a[0].0, a[1].0),
            );
            let (t2, t3) = (
                _mm_unpacklo_ps(a[2].0, a[3].0),
                _mm_unpackhi_ps(a[2].0, a[3].0),
            );
            let ra = [
                _mm_movelh_ps(t0, t2),
                _mm_movehl_ps(t2, t0),
                _mm_movelh_ps(t1, t3),
                _mm_movehl_ps(t3, t1),
            ];
            let rb = [
                _mm_castps_pd(_mm_unpacklo_ps(b[0].0, b[1].0)),
                _mm_castps_pd(_mm_unpackhi_ps(b[0].0, b[1].0)),
            ];
            for (l, row) in rows.iter_mut().enumerate() {
                let row = row as *mut AroundHorse as *mut u8;
                // SAFETY: both stores stay inside the row (repr(C): 4 + 2 consecutive f32 fields).
                _mm_storeu_ps(
                    row.add(offset_of!(AroundHorse, distance_gap)) as *mut f32,
                    ra[l],
                );
                let pb = row.add(offset_of!(AroundHorse, speed_gap)) as *mut f64;
                if l % 2 == 0 {
                    _mm_storel_pd(pb, rb[l / 2]);
                } else {
                    _mm_storeh_pd(pb, rb[l / 2]);
                }
            }
        }
    }
}

/// Portable version of the x86_64 module above.
#[cfg(not(target_arch = "x86_64"))]
mod v4 {
    #[derive(Clone, Copy)]
    pub struct F([f32; 4]);
    #[derive(Clone, Copy)]
    pub struct M([bool; 4]);

    impl F {
        pub fn splat(x: f32) -> F {
            F([x; 4])
        }
        pub fn load(a: &[f32], c: usize) -> F {
            F(a[c..c + 4].try_into().unwrap())
        }
        pub fn sub(self, b: F) -> F {
            F(std::array::from_fn(|l| self.0[l] - b.0[l]))
        }
        pub fn add(self, b: F) -> F {
            F(std::array::from_fn(|l| self.0[l] + b.0[l]))
        }
        pub fn mul(self, b: F) -> F {
            F(std::array::from_fn(|l| self.0[l] * b.0[l]))
        }
        pub fn abs_keep_neg_zero(self) -> F {
            F(self.0.map(|x| if 0.0 > x { -x } else { x }))
        }
        pub fn lt(self, b: F) -> M {
            M(std::array::from_fn(|l| self.0[l] < b.0[l]))
        }
        pub fn le(self, b: F) -> M {
            M(std::array::from_fn(|l| self.0[l] <= b.0[l]))
        }
        pub fn nlt(self, b: F) -> M {
            M(std::array::from_fn(|l| !(self.0[l] < b.0[l])))
        }
        pub fn min(self, b: F) -> F {
            F(std::array::from_fn(|l| {
                if self.0[l] < b.0[l] {
                    self.0[l]
                } else {
                    b.0[l]
                }
            }))
        }
        pub fn or_nan(self, m: M) -> F {
            F(std::array::from_fn(|l| {
                if m.0[l] { f32::NAN } else { self.0[l] }
            }))
        }
        pub fn to_array(self) -> [f32; 4] {
            self.0
        }
        pub fn gt(self, b: F) -> M {
            M(std::array::from_fn(|l| self.0[l] > b.0[l]))
        }
        pub fn ge(self, b: F) -> M {
            M(std::array::from_fn(|l| self.0[l] >= b.0[l]))
        }
    }

    impl M {
        pub fn none() -> M {
            M([false; 4])
        }
        pub fn and(self, b: M) -> M {
            M(std::array::from_fn(|l| self.0[l] & b.0[l]))
        }
        pub fn or(self, b: M) -> M {
            M(std::array::from_fn(|l| self.0[l] | b.0[l]))
        }
        pub fn andnot(self, b: M) -> M {
            M(std::array::from_fn(|l| self.0[l] & !b.0[l]))
        }
        pub fn bits(self) -> u32 {
            (0..4).map(|l| (self.0[l] as u32) << l).sum()
        }
    }

    pub fn write_rows(
        rows: &mut [super::AroundHorse; super::MAX_HORSES],
        c: usize,
        a: [F; 4],
        b: [F; 2],
    ) {
        for l in 0..4 {
            let r = &mut rows[c + l];
            (
                r.distance_gap,
                r.distance_gap_abs,
                r.lane_gap,
                r.lane_gap_abs,
            ) = (a[0].0[l], a[1].0[l], a[2].0[l], a[3].0[l]);
            (r.speed_gap, r.speed_gap_abs) = (b[0].0[l], b[1].0[l]);
        }
    }
}

/// Whether a horse `distance_gap` ahead blocks the front. The lane tolerance narrows with distance.
pub fn check_front_block(p: &ParamDefine, distance_gap: f32, lane_gap_abs: f32) -> bool {
    let b = &p.Block;
    if 0.0 >= distance_gap || distance_gap >= b.FrontBlockDistanceGap {
        return false;
    }
    // Evaluated in f64 as one expression.
    let tol = ((1.0 - (distance_gap as f64 / b.FrontBlockDistanceGap as f64) * 0.6f32 as f64)
        * b.FrontBlockLaneGap as f64) as f32;
    !(lane_gap_abs > tol)
}

/// Whether a horse alongside blocks a side (one in exactly the same lane does not).
pub fn check_side_block(p: &ParamDefine, distance_gap_abs: f32, lane_gap_abs: f32) -> bool {
    let b = &p.Block;
    if distance_gap_abs >= b.SideBlockDistanceGap || lane_gap_abs >= b.SideBlockLaneGap {
        return false;
    }
    0.0 > lane_gap_abs || lane_gap_abs > 0.0
}

/// Whether a horse at these gaps is inside the vision cone of depth `v`: half-width 1/18 lane at the nose, widening
/// to 0.375 at `v`.
pub fn is_visible(v: f32, distance_gap: f32, lane_gap_abs: f32) -> bool {
    if 0.0 >= v || 0.0 > distance_gap || distance_gap > v {
        return false;
    }
    // Evaluated in f64 as one expression.
    let w = (((distance_gap as f64 / v as f64) * 0.638888896f32 as f64 + 0.111111112f32 as f64)
        * 0.5) as f32;
    !(lane_gap_abs > w)
}

/// Front / side block timers, from the start-of-frame scan.
pub fn update_block_time(race: &mut Race, i: usize, dt: f32) {
    let front = block_horse_front(&race.horses[i]);
    let front_hp_empty = front.is_some_and(|j| race.horses[j].hp <= 0.0);
    let h = &mut race.horses[i];
    let side = h.ai.block_horse_in.is_some() || h.ai.block_horse_out.is_some();
    if front.is_some() {
        h.block_front_accumulate_time += dt;
    }
    h.block_front_continue_time = if front.is_some() {
        h.block_front_continue_time + dt
    } else {
        0.0
    };
    h.block_front_hp_empty_continue_time = if front_hp_empty {
        h.block_front_hp_empty_continue_time + dt
    } else {
        0.0
    };
    if side {
        h.block_side_continue_time += dt;
        // Per-phase maximum; Finished has no entry.
        if let Some(stored) = h
            .block_side_max_continue_time_by_phase
            .get_mut(h.phase as usize)
        {
            if *stored < h.block_side_continue_time {
                *stored = h.block_side_continue_time;
            }
        }
    } else {
        h.block_side_continue_time = 0.0;
    }
}

/// How long the horse one place ahead has stayed near (and near in lane), while the order is unchanged.
pub fn update_in_front_horse_near_time(race: &mut Race, i: usize, dt: f32) {
    let p = &race.data.param.Skill;
    let (cur, prev) = (race.horses[i].cur_order, race.horses[i].prev_order);
    if cur == 0 || cur != prev {
        let h = &mut race.horses[i];
        h.in_front_horse_near_continue_time = 0.0;
        h.in_front_horse_near_lane_continue_time = 0.0;
        return;
    }
    let f = &race.horses[horse_by_order(race, cur - 1)];
    let (f_dist, f_lane) = (f.distance, f.lane_distance);
    let (near_d, near_l) = (p.InfrontHorseNearDistance, p.InfrontHorseNearLaneDistance);
    let h = &mut race.horses[i];
    if f_dist - h.distance > near_d {
        h.in_front_horse_near_continue_time = 0.0;
        h.in_front_horse_near_lane_continue_time = 0.0;
    } else {
        h.in_front_horse_near_continue_time += dt;
        if (h.lane_distance - f_lane).abs() <= near_l {
            h.in_front_horse_near_lane_continue_time += dt;
        } else {
            h.in_front_horse_near_lane_continue_time = 0.0;
        }
    }
}

/// How long the horse one place behind has stayed near (and near in lane), while the order is unchanged.
pub fn update_behind_horse_near_time(race: &mut Race, i: usize, dt: f32) {
    let p = &race.data.param.Skill;
    let (cur, prev) = (race.horses[i].cur_order, race.horses[i].prev_order);
    if cur != race.field.last_order && cur == prev {
        let b = &race.horses[horse_by_order(race, cur + 1)];
        let (b_dist, b_lane) = (b.distance, b.lane_distance);
        let (near_d, near_l) = (p.BehindHorseNearDistance, p.BehindHorseNearLaneDistance);
        let h = &mut race.horses[i];
        if h.distance - b_dist <= near_d {
            h.behind_horse_near_continue_time += dt;
            if (h.lane_distance - b_lane).abs() <= near_l {
                h.behind_horse_near_lane_continue_time += dt;
            } else {
                h.behind_horse_near_lane_continue_time = 0.0;
            }
            return;
        }
    }
    let h = &mut race.horses[i];
    h.behind_horse_near_continue_time = 0.0;
    h.behind_horse_near_lane_continue_time = 0.0;
}

/// As `update_behind_horse_near_time`, once per (distance, lane) threshold pair of the skill params.
pub fn update_behind_horse_near_time_param_set(race: &mut Race, i: usize, dt: f32) {
    let params = &race.data.param.Skill.BehindNearParamArray;
    let (cur, prev) = (race.horses[i].cur_order, race.horses[i].prev_order);
    if cur != race.field.last_order && cur == prev {
        let b = &race.horses[horse_by_order(race, cur + 1)];
        let (b_dist, b_lane) = (b.distance, b.lane_distance);
        let h = &mut race.horses[i];
        let d_gap = h.distance - b_dist;
        let l_gap = (h.lane_distance - b_lane).abs();
        for (t, p) in h.behind_near_lane_times.iter_mut().zip(params) {
            if p.Distance < d_gap || p.LaneDistance < l_gap {
                *t = 0.0;
            } else {
                *t += dt;
            }
        }
    } else {
        race.horses[i]
            .behind_near_lane_times
            .iter_mut()
            .for_each(|t| *t = 0.0);
    }
}

/// The front-block horse index.
pub fn block_horse_front(h: &Horse) -> Option<usize> {
    let ai = &h.ai;
    ai.block_horse.map(|k| ai.around_horses[k].info)
}

/// On the final straight.
pub fn is_straight_last(h: &Horse) -> bool {
    h.is_straight && h.is_final_corner
}

/// Vision depth after skills, at least 0 (NaN → 0).
pub fn visible_distance(h: &Horse) -> f32 {
    max(
        h.skill_modifier_receiver
            .apply_modifier(SkillModifierParam::VisibleDistance, h.base_visible_distance),
        0.0,
    )
}

/// Free to move inward: no inside blocker and not at the inner limit.
pub fn is_enable_in_move(h: &Horse) -> bool {
    h.ai.block_horse_in.is_none() && !(h.lane_distance_min + 0.0001 >= h.lane_distance)
}

/// Free to move outward: no outside blocker and not at the outer limit.
pub fn is_enable_out_move(h: &Horse) -> bool {
    h.ai.block_horse_out.is_none() && !(h.lane_distance >= h.lane_distance_max)
}

/// Whether there is room for a lane change of `lane_gap_range` (negative = inward).
pub fn check_lane_space(h: &Horse, lane_gap_range: f32) -> bool {
    if 0.0 > lane_gap_range {
        h.ai.in_lane_space >= -lane_gap_range
    } else {
        h.ai.out_lane_space >= lane_gap_range
    }
}

pub fn is_block_front(h: &Horse) -> bool {
    h.ai.block_horse.is_some()
}

pub fn is_block_side(h: &Horse) -> bool {
    h.ai.block_horse_in.is_some() || h.ai.block_horse_out.is_some()
}

/// Blocked in front and unable to move to either side.
pub fn is_block_all(h: &Horse) -> bool {
    is_block_front(h) && !is_enable_in_move(h) && !is_enable_out_move(h)
}

/// All three surround flags set.
pub fn is_surrounded(h: &Horse) -> bool {
    h.ai.is_surround_out && h.ai.is_surround_ahead && h.ai.is_surround_behind
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::test_util::ai_race;

    fn place(race: &mut Race, i: usize, dist: f32, lane: f32) {
        race.horses[i].distance = dist;
        race.horses[i].lane_distance = lane;
    }

    #[test]
    fn constants_bits() {
        assert_eq!(0.638888896f32.to_bits(), 0x3f238e39);
        assert_eq!(0.111111112f32.to_bits(), 0x3de38e39);
        assert_eq!(0.0001f32.to_bits(), 0x38d1b717);
        assert_eq!(0.6f32.to_bits(), 0x3f19999a);
    }

    #[test]
    fn f32_vision_cone_within_margin() {
        let mut x = 12345u64;
        let mut rnd = || {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 40) as f32 / (1u64 << 24) as f32
        };
        for _ in 0..1_000_000 {
            let v = 1e-3 + rnd() * 100.0;
            let dg = rnd() * v;
            let exact = (((dg as f64 / v as f64) * 0.638888896f32 as f64 + 0.111111112f32 as f64)
                * 0.5) as f32;
            let approx = dg * (1.0 / v * 0.638888896 * 0.5) + 0.111111112 * 0.5;
            assert!((exact - approx).abs() < VIS_MARGIN / 3.0, "{dg} {v}");
        }
    }

    #[test]
    fn f32_front_block_tolerance_within_margin() {
        let mut x = 12345u64;
        let mut rnd = || {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 40) as f32 / (1u64 << 24) as f32
        };
        for _ in 0..1_000_000 {
            let fd = 1e-3 + rnd() * 100.0;
            let fl = (rnd() - 0.5) * 10.0;
            let dg = rnd() * fd;
            let exact = ((1.0 - (dg as f64 / fd as f64) * 0.6f32 as f64) * fl as f64) as f32;
            let k = (-(0.6f32 as f64 / fd as f64) * fl as f64) as f32;
            let approx = dg * k + fl;
            assert!(
                (exact - approx).abs() <= fl.abs() * FRONT_MARGIN / 10.0,
                "{dg} {fd} {fl}"
            );
        }
    }

    #[test]
    fn scan_blocks_spaces_vision() {
        let mut race = ai_race(6);
        place(&mut race, 0, 100.0, 0.30);
        place(&mut race, 1, 101.0, 0.30); // front, 1 m: front block
        place(&mut race, 2, 101.0, 0.31); // front, same gap: loses the tie to horse 1 (strict <)
        place(&mut race, 3, 100.5, 0.25); // inside, 0.5 m: side block in, in-space 0.05
        place(&mut race, 4, 99.5, 0.20); // inside, -0.5 m: later side-block-in match wins; space stays 0.05
        place(&mut race, 5, 98.0, 0.30); // behind beyond 1.05 m: isBack, ignored except near
        snapshot_scan_view(&mut race);
        update_around_horses_param(&mut race, 0, 0.0666);
        let ai = &race.horses[0].ai;
        assert_eq!(block_horse_front(&race.horses[0]), Some(1));
        assert_eq!(ai.block_horse_in.map(|k| ai.around_horses[k].info), Some(4));
        assert_eq!(
            ai.block_horse_out.map(|k| ai.around_horses[k].info),
            Some(2)
        ); // 1.0 m < 1.05 m, lane +0.01
        assert!((ai.in_lane_space - 0.05).abs() < 1e-6);
        assert!((ai.out_lane_space - 0.01).abs() < 1e-6);
        let vis: Vec<usize> = ai.visibility.visible_horses
            [..ai.visibility.visible_horse_count as usize]
            .iter()
            .map(|&k| ai.around_horses[k].info)
            .collect();
        assert_eq!(vis, [1, 2, 3]); // cone half-width at 0.5 m ≈ 0.0635 ≥ 0.05
        assert_eq!(ai.near_horse_count, 5);
        assert!(!is_enable_in_move(&race.horses[0]));
        assert!(!is_enable_out_move(&race.horses[0]));
        assert!(is_block_all(&race.horses[0]));
    }
}
