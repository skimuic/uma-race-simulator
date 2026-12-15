//! The course's world path and the Unity vector math it needs.
//! Only the world position `W(d, l)` matters: it feeds the per-frame displacement cap and
//! `Race::world_per_metre`, so the math must be bit-exact.

use crate::data::course::Quaternion;
use crate::data::course::{lane_path_name, round_lane_path_name};
use crate::data::{CourseLaneAnim, GameData};
use crate::sim::race::RaceInfo;
use crate::sim::util::{clamp01, f32_to_i32};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Quaternion {
    /// Normalized lerp with `t` clamped to [0, 1], towards `-b` when the dot is negative.
    /// Plain f32 (a Unity native).
    pub fn lerp(a: Quaternion, b: Quaternion, t: f32) -> Quaternion {
        let t = clamp01(t);
        let q = if Self::dot(a, b) < 0.0 {
            Quaternion {
                x: a.x + t * (-b.x - a.x),
                y: a.y + t * (-b.y - a.y),
                z: a.z + t * (-b.z - a.z),
                w: a.w + t * (-b.w - a.w),
            }
        } else {
            Quaternion {
                x: a.x + t * (b.x - a.x),
                y: a.y + t * (b.y - a.y),
                z: a.z + t * (b.z - a.z),
                w: a.w + t * (b.w - a.w),
            }
        };
        let m = Self::dot(q, q).sqrt();
        Quaternion {
            x: q.x / m,
            y: q.y / m,
            z: q.z / m,
            w: q.w / m,
        }
    }

    fn dot(a: Quaternion, b: Quaternion) -> f32 {
        ((a.x * b.x + a.y * b.y) + a.z * b.z) + a.w * b.w
    }

    /// From Euler angles in radians, Unity's ZXY order `(qY * qX) * qZ`. Only ever called with (0, 0, 0) or
    /// (0, PI, 0).
    pub fn euler(v: Vector3) -> Quaternion {
        let (sx, cx) = ((v.x / 2.0).sin(), (v.x / 2.0).cos());
        let (sy, cy) = ((v.y / 2.0).sin(), (v.y / 2.0).cos());
        let (sz, cz) = ((v.z / 2.0).sin(), (v.z / 2.0).cos());
        let qx = Quaternion {
            x: sx,
            y: 0.0,
            z: 0.0,
            w: cx,
        };
        let qy = Quaternion {
            x: 0.0,
            y: sy,
            z: 0.0,
            w: cy,
        };
        let qz = Quaternion {
            x: 0.0,
            y: 0.0,
            z: sz,
            w: cz,
        };
        Self::mul(Self::mul(qy, qx), qz)
    }

    /// The conjugate (the inverse of a unit quaternion).
    pub fn inverse(q: Quaternion) -> Quaternion {
        Quaternion {
            x: -q.x,
            y: -q.y,
            z: -q.z,
            w: q.w,
        }
    }

    /// Hamilton product `lhs * rhs`, in Unity's term order.
    pub fn mul(lhs: Quaternion, rhs: Quaternion) -> Quaternion {
        // Each component one f64 expression, rounded once.
        let (a, b) = (lhs, rhs);
        let f = |v: f32| v as f64;
        Quaternion {
            x: (((f(a.w) * f(b.x) + f(a.x) * f(b.w)) + f(a.y) * f(b.z)) - f(a.z) * f(b.y)) as f32,
            y: (((f(a.w) * f(b.y) + f(a.y) * f(b.w)) + f(a.z) * f(b.x)) - f(a.x) * f(b.z)) as f32,
            z: (((f(a.w) * f(b.z) + f(a.z) * f(b.w)) + f(a.x) * f(b.y)) - f(a.y) * f(b.x)) as f32,
            w: (((f(a.w) * f(b.w) - f(a.x) * f(b.x)) - f(a.y) * f(b.y)) - f(a.z) * f(b.z)) as f32,
        }
    }
}

/// Position and rotation of the lane animation at key time `t` (0..1000). An empty `valueY` means y = 0.
#[inline(always)]
pub fn sample(anim: &CourseLaneAnim, t: f32) -> (Vector3, Quaternion) {
    let k = &anim.key;
    // Perf: the in-range conversion without `f32_to_i32`'s NaN / range selects on the dependency chain.
    // SAFETY: `t` is in [0, 2^31), so truncation fits an i32.
    let i = if (0.0..2147483648.0).contains(&t) {
        unsafe { t.to_int_unchecked::<i32>() }
    } else {
        f32_to_i32(t)
    };
    // The fraction is clamped to [0, 1] only for the lerp.
    let frac = t - i as f32;
    let has_y = !k.valueY.is_empty();
    let in_range = i >= 0
        && (i as usize) < k.valueX.len()
        && (i as usize) < k.valueZ.len()
        && (!has_y || (i as usize) < k.valueY.len());
    let y_at = |j: usize| if has_y { k.valueY[j] } else { 0.0 };
    let pos = if !in_range {
        // Zero; unreachable for t in [0, 1000].
        Vector3::default()
    } else if (i as usize) < k.valueX.len() - 1 {
        let (i0, i1) = (i as usize, i as usize + 1);
        let frac = clamp01(frac);
        // `(b - a) * frac + a` in f64, rounded once.
        let l = |a: f32, b: f32| ((b as f64 - a as f64) * frac as f64 + a as f64) as f32;
        Vector3 {
            x: l(k.valueX[i0], k.valueX[i1]),
            y: l(y_at(i0), y_at(i1)),
            z: l(k.valueZ[i0], k.valueZ[i1]),
        }
    } else {
        let n = k.valueX.len() - 1;
        Vector3 {
            x: k.valueX[n],
            y: y_at(n),
            z: k.valueZ[n],
        }
    };
    let r = &k.rotation;
    let rot = if i < r.len() as i32 - 1 {
        Quaternion::lerp(r[i as usize], r[i as usize + 1], t - i as f32)
    } else {
        r[r.len() - 1]
    };
    (pos, rot)
}

/// Keyframes `i` and `i + 1` of a lane path, laid out for [`sample`]'s interpolation in one cache line.
#[derive(Clone, Copy, Debug, Default)]
#[repr(C, align(64))]
pub struct LaneSegment {
    /// x, y, z (y = 0 for a path without y), 0.
    p0: [f32; 4],
    p1: [f32; 4],
    r0: Quaternion,
    /// The rotation lerp's step: `r1 - r0`, or `-r1 - r0` when `dot(r0, r1) < 0`.
    dr: Quaternion,
}

/// The segments `i` for which [`sample`] interpolates both position and rotation between keys `i` and `i + 1`.
pub fn segments(k: &crate::data::course::CourseLaneKey) -> Arc<[LaneSegment]> {
    let has_y = !k.valueY.is_empty();
    let keys = k
        .valueX
        .len()
        .min(k.valueZ.len())
        .min(k.rotation.len())
        .min(if has_y { k.valueY.len() } else { usize::MAX });
    let p = |j: usize| {
        [
            k.valueX[j],
            if has_y { k.valueY[j] } else { 0.0 },
            k.valueZ[j],
            0.0,
        ]
    };
    (0..keys.saturating_sub(1))
        .map(|i| {
            let (a, b) = (k.rotation[i], k.rotation[i + 1]);
            let dr = if Quaternion::dot(a, b) < 0.0 {
                Quaternion {
                    x: -b.x - a.x,
                    y: -b.y - a.y,
                    z: -b.z - a.z,
                    w: -b.w - a.w,
                }
            } else {
                Quaternion {
                    x: b.x - a.x,
                    y: b.y - a.y,
                    z: b.z - a.z,
                    w: b.w - a.w,
                }
            };
            LaneSegment {
                p0: p(i),
                p1: p(i + 1),
                r0: a,
                dr,
            }
        })
        .collect()
}

/// [`sample`], from the anim's [`segments`] where they cover `t`.
#[inline(always)]
fn sample_fast(anim: &CourseLaneAnim, segs: &[LaneSegment], t: f32) -> (Vector3, Quaternion) {
    if (0.0..2147483648.0).contains(&t) {
        // SAFETY: `t` is in [0, 2^31).
        let i = unsafe { t.to_int_unchecked::<u32>() } as usize;
        if let Some(s) = segs.get(i) {
            // Exact and in [0, 1) (i < 2^24), so the lerps' clamps are no-ops.
            let frac = t - i as f32;
            let l = |a: f32, b: f32| ((b as f64 - a as f64) * frac as f64 + a as f64) as f32;
            let pos = Vector3 {
                x: l(s.p0[0], s.p1[0]),
                y: l(s.p0[1], s.p1[1]),
                z: l(s.p0[2], s.p1[2]),
            };
            let (a, d) = (s.r0, s.dr);
            let q = Quaternion {
                x: a.x + frac * d.x,
                y: a.y + frac * d.y,
                z: a.z + frac * d.z,
                w: a.w + frac * d.w,
            };
            let m = Quaternion::dot(q, q).sqrt();
            return (
                pos,
                Quaternion {
                    x: q.x / m,
                    y: q.y / m,
                    z: q.z / m,
                    w: q.w / m,
                },
            );
        }
    }
    sample(anim, t)
}

/// The course path: the main lane animation, the optional overrun loop, and the goal frame for
/// extrapolating past both. View-only fields (bank angle) omitted.
#[derive(Clone, Debug, Default)]
pub struct CourseLane {
    pub course_lane_anim: Arc<CourseLaneAnim>,
    pub course_over_run_lane_anim: Option<Arc<CourseLaneAnim>>,
    segments: Arc<[LaneSegment]>,
    over_run_segments: Arc<[LaneSegment]>,
    pub goal_pos: Vector3,
    /// Goal heading per metre (from 10 m before the goal).
    pub goal_dir: Vector3,
    pub goal_rot: Quaternion,
    /// Euler angles in degrees.
    pub rotation_fix: Vector3,
    pub rotation_fix_rot: Quaternion,
    /// Never read by the sim.
    pub inv_rotation_fix_rot: Quaternion,
    pub start_position: Vector3,
    pub start_rotation: Quaternion,
}

/// Right-handed courses are turned 180° about y.
const ROTATION_FIX_RIGHT: Vector3 = Vector3 {
    x: 0.0,
    y: 180.0,
    z: 0.0,
};
const ROTATION_FIX_LEFT: Vector3 = Vector3 {
    x: 0.0,
    y: 0.0,
    z: 0.0,
};

impl CourseLane {
    pub fn new(
        is_right: bool,
        lane_anim: Arc<CourseLaneAnim>,
        over_run_anim: Option<Arc<CourseLaneAnim>>,
        course_distance: i32,
    ) -> CourseLane {
        let mut lane = CourseLane::default();
        lane.rotation_fix = if is_right {
            ROTATION_FIX_RIGHT
        } else {
            ROTATION_FIX_LEFT
        };
        let f = lane.rotation_fix;
        lane.rotation_fix_rot = Quaternion::euler(Vector3 {
            x: f.x * 0.017453292,
            y: f.y * 0.017453292,
            z: f.z * 0.017453292,
        });
        lane.inv_rotation_fix_rot = Quaternion::inverse(lane.rotation_fix_rot);
        (lane.start_position, lane.start_rotation) = sample(&lane_anim, 0.0);
        let segs = |a: &CourseLaneAnim| a.segments.get_or_init(|| segments(&a.key)).clone();
        lane.segments = segs(&lane_anim);
        lane.over_run_segments = over_run_anim.as_deref().map_or_else(Default::default, segs);
        lane.course_lane_anim = lane_anim;
        lane.course_over_run_lane_anim = over_run_anim;
        let (p, _) = lane.lane_transform(course_distance as f32 - 10.0);
        (lane.goal_pos, lane.goal_rot) = lane.lane_transform(course_distance as f32);
        lane.goal_dir = Vector3 {
            x: (lane.goal_pos.x - p.x) * 0.1,
            y: (lane.goal_pos.y - p.y) * 0.1,
            z: (lane.goal_pos.z - p.z) * 0.1,
        };
        lane
    }

    /// Lane-0 position and rotation at course distance `distance`. Past the main path it loops the overrun
    /// path (`fmod` of the distance beyond the main path), or extrapolates from the goal when there is none.
    /// The rotation is `sampled * rotation_fix_rot`.
    #[inline(always)]
    pub fn lane_transform(&self, distance: f32) -> (Vector3, Quaternion) {
        let anim = &self.course_lane_anim;
        let len = anim.Distance as f32;
        let (sample_anim, segs, t) = if len >= distance {
            // The key time in f64, rounded once. Pairs with the f64 lerp in `sample`.
            (
                anim,
                &self.segments,
                (distance as f64 / len as f64 * 1000.0) as f32,
            )
        } else if let Some(over) = &self.course_over_run_lane_anim {
            let olen = over.Distance as f32 as f64;
            let past = distance as f64 - len as f64;
            // Likewise in f64. Perf: `x % y` is `x` for |x| < y, skipping the `fmod` call on the first lap.
            let lap = if past.abs() < olen { past } else { past % olen };
            (over, &self.over_run_segments, (lap / olen * 1000.0) as f32)
        } else {
            let d = distance - len;
            let g = self.goal_pos;
            let gd = self.goal_dir;
            return (
                Vector3 {
                    x: gd.x * d + g.x,
                    y: gd.y * d + g.y,
                    z: gd.z * d + g.z,
                },
                self.goal_rot,
            );
        };
        let (pos, q) = sample_fast(sample_anim, segs, t);
        let fix = self.rotation_fix_rot;
        // The identity fix (left-handed courses) leaves `q` unchanged up to the sign of zero components.
        (
            pos,
            if fix.y == 0.0 && fix.w == 1.0 {
                q
            } else {
                mul_y_rotation(q, fix)
            },
        )
    }
}

pub fn load_course_lane_anims(
    data: &GameData,
    info: &RaceInfo,
) -> (Arc<CourseLaneAnim>, Option<Arc<CourseLaneAnim>>) {
    let cs = &info.race_course_set;
    let name = lane_path_name(cs.race_track_id, cs.distance, cs.ground, cs.inout, 0);
    let anim = data
        .course_paths
        .get(&name)
        .unwrap_or_else(|| panic!("coursepath {name} not loaded"));
    let round = data
        .course_paths
        .get(&round_lane_path_name(cs.race_track_id, cs.ground, 0));
    (anim, round)
}

/// `q * fix` for a rotation `fix` about y only (`fix.x`, `fix.z` zero, as both course rotation fixes are).
/// Each component is `Quaternion::mul` without its zero terms, which can only flip the sign of a zero component; the
/// rotation only reaches world positions, and those are only read through squared differences.
fn mul_y_rotation(a: Quaternion, fix: Quaternion) -> Quaternion {
    debug_assert!(fix.x == 0.0 && fix.z == 0.0);
    let f = |v: f32| v as f64;
    let (s, c) = (f(fix.y), f(fix.w));
    Quaternion {
        x: (f(a.x) * c - f(a.z) * s) as f32,
        y: (f(a.w) * s + f(a.y) * c) as f32,
        z: (f(a.z) * c + f(a.x) * s) as f32,
        w: (f(a.w) * c - f(a.y) * s) as f32,
    }
}

/// World position at `(distance, lane_distance)`: the lane-0 origin offset sideways by `lane_distance * 11.25`, i.e.
/// Unity's `rotation * (lane_distance * 11.25, 0, 0)` (products f32 temporaries, each component one f64 expression)
/// without its zero terms (exact, see [`mul_y_rotation`]).
pub fn world_position(lane: &CourseLane, distance: f32, lane_distance: f32) -> Vector3 {
    lane_offset(lane.lane_transform(distance), lane_distance)
}

/// [`world_position`] from the lane-0 transform `(origin, q)` at the distance.
#[inline]
pub fn lane_offset((origin, q): (Vector3, Quaternion), lane_distance: f32) -> Vector3 {
    let px = (lane_distance * 11.25) as f64;
    let (y2, z2) = (q.y + q.y, q.z + q.z);
    let (yy, zz, xy, xz, wy, wz) = (q.y * y2, q.z * z2, q.x * y2, q.x * z2, q.w * y2, q.w * z2);
    let f = |v: f32| v as f64;
    let r = Vector3 {
        x: ((1.0 - (f(yy) + f(zz))) * px) as f32,
        y: ((f(xy) + f(wz)) * px) as f32,
        z: ((f(xz) - f(wy)) * px) as f32,
    };
    Vector3 {
        x: r.x + origin.x,
        y: r.y + origin.y,
        z: r.z + origin.z,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `sample_fast` is bit-identical to `sample` on every lane path, at key boundaries and random key times.
    #[test]
    fn sample_fast_matches_sample() {
        let bits =
            |(p, q): (Vector3, Quaternion)| [p.x, p.y, p.z, q.x, q.y, q.z, q.w].map(f32::to_bits);
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut rnd = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 40) as f32 / (1u64 << 24) as f32
        };
        let dir = std::path::Path::new(crate::data::DATA_DIR);
        let mut n = 0;
        for sub in ["coursepath", "coursepath_pre_2026-07"] {
            for e in std::fs::read_dir(dir.join(sub)).unwrap() {
                let s = std::fs::read_to_string(e.unwrap().path()).unwrap();
                let anim: CourseLaneAnim = serde_json::from_str(&s).unwrap();
                let segs = segments(&anim.key);
                // `sample` panics on t <= -1 and NaN (never reached), and so does `sample_fast`.
                let mut ts = vec![-0.0, -0.5, 1e9];
                for i in 0..=anim.key.valueX.len() + 1 {
                    let i = i as f32;
                    ts.extend([
                        i,
                        i + 0.5,
                        f32::from_bits((i + 1.0).to_bits() - 1),
                        f32::from_bits(i.to_bits() + 1),
                    ]);
                }
                ts.extend((0..20000).map(|_| rnd() * 1003.0 - 0.99));
                for t in ts {
                    assert_eq!(
                        bits(sample_fast(&anim, &segs, t)),
                        bits(sample(&anim, t)),
                        "t = {t}"
                    );
                }
                n += 1;
            }
        }
        assert!(n > 100);
    }
}
