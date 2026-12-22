//! Exploratory: when does each inherited unique fire, and how much of its acceleration lands while the runner is
//! still speeding up after the 2/3 mark? Every candidate rides muted (no effect), so all are timed in the same races.
//!   inherit_timing <study_eq.json> <data_dir> <races per map and lobby> <threads> <out.csv>
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use uma_race_sim::api::SkillInput;
use uma_race_sim::data::{DataEra, GameData};
use uma_race_sim::draft::config::Style;
use uma_race_sim::draft::draftsim::{DraftConfig, Rng};
use uma_race_sim::draft::rules::Team;
use uma_race_sim::draft::run::{SlotSpec, build_race_slots};

#[derive(Default, Clone)]
struct Cell {
    n: u64,
    fired: u64,
    useful: f64,
    accel_time: f64,
    pos: f64,
    win: f64,
    ok: [u64; 3],
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let cfg = DraftConfig::from_json(&std::fs::read_to_string(&a[0]).unwrap()).unwrap();
    let data = GameData::load(Path::new(&a[1]), DataEra::current()).unwrap();
    let reps: usize = a[2].parse().unwrap();
    let threads: usize = a[3].parse().unwrap();
    // candidate -> accel value per detail (from the CSV written by the driver script)
    let mut cand: BTreeMap<i32, [f64; 6]> = BTreeMap::new();
    for l in std::fs::read_to_string(&a[5]).unwrap().lines() {
        let v: Vec<f64> = l.split(',').map(|x| x.parse().unwrap()).collect();
        cand.insert(v[0] as i32, [v[1], v[2], v[3], v[4], v[5], v[6]]);
    }
    let dist: BTreeMap<i32, f32> = std::fs::read_to_string(&a[6])
        .unwrap()
        .lines()
        .map(|l| {
            let (c, d) = l.split_once(',').unwrap();
            (c.parse().unwrap(), d.parse().unwrap())
        })
        .collect();
    let next = AtomicUsize::new(0);
    let acc: Mutex<BTreeMap<(i32, String, u8, i32), Cell>> = Mutex::new(BTreeMap::new());
    let n_maps = cfg.maps.len();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let m = next.fetch_add(1, Ordering::Relaxed);
                    if m >= n_maps {
                        break;
                    }
                    let map = &cfg.maps[m];
                    let mut loc: BTreeMap<(i32, String, u8, i32), Cell> = BTreeMap::new();
                    for lobby in 0..2u8 {
                        for r in 0..reps {
                            let key = (7u64 << 40)
                                + ((m as u64) << 24)
                                + ((lobby as u64) << 23)
                                + r as u64;
                            let mut rng = Rng::new(key);
                            let mut used = HashSet::new();
                            let mut f: Vec<(usize, Style)> = Vec::new();
                            if lobby == 1 {
                                let rw: Vec<usize> = (0..cfg.roster.len())
                                    .filter(|&u| cfg.roster[u].runaway_capable())
                                    .collect();
                                let u = rw[rng.below(rw.len())];
                                used.insert(u);
                                f.push((u, Style::Runaway));
                            }
                            while f.len() < 10 {
                                let u = rng.below(cfg.roster.len());
                                let st: Vec<Style> = cfg.roster[u]
                                    .builds
                                    .keys()
                                    .copied()
                                    .filter(|&s| s != Style::Runaway)
                                    .collect();
                                if st.is_empty() || !used.insert(u) {
                                    continue;
                                }
                                f.push((u, st[rng.below(st.len())]));
                            }
                            let slots: Vec<SlotSpec> = f
                                .iter()
                                .enumerate()
                                .map(|(i, &(u, st))| {
                                    let mut h = cfg.roster[u].horse_input_on(
                                        st,
                                        cfg.motivation,
                                        true,
                                        cfg.stat_override.as_ref(),
                                        None,
                                        &data,
                                        map,
                                    );
                                    h.skills
                                        .retain(|k| !(900000..1000000).contains(&k.skill_id));
                                    for &c in cand.keys() {
                                        if 1000 + (c % 10000) / 10 != h.chara_id {
                                            h.skills.push(SkillInput { skill_id: c, level: 1 });
                                            h.muted_skills.push(c);
                                        }
                                    }
                                    SlotSpec {
                                        team: if i < 5 { Team::A } else { Team::B },
                                        style: st,
                                        input: h,
                                    }
                                })
                                .collect();
                            let setup = build_race_slots(cfg.race_type, map, slots, key);
                            let d = dist[&map.course_set_id];
                            let out = uma_race_sim::sim::simulate(&setup.input, &data);
                            if m == 0 && r == 0 && lobby == 0 {
                                eprintln!(
                                    "frames {} dt {}",
                                    out.frames.len(),
                                    out.frames[20].time - out.frames[19].time
                                );
                            }
                            for (slot, &(_, st)) in f.iter().enumerate() {
                                let g = setup.gate_of_slot[slot];
                                let tr: Vec<(f32, f32, f32)> = out
                                    .frames
                                    .iter()
                                    .map(|x| (x.time, x.horses[g].distance, x.horses[g].speed))
                                    .take_while(|x| x.1 < d)
                                    .collect();
                                // Distance at a time, linear between frames; one engine step (~2 m) of tolerance is
                                // allowed on the activation side.
                                let at = |t: f64| -> f64 {
                                    match tr.iter().position(|x| x.0 as f64 >= t) {
                                        Some(0) => tr[0].1 as f64,
                                        Some(j) => {
                                            let (p, q) = (tr[j - 1], tr[j]);
                                            let w = (t - p.0 as f64) / (q.0 - p.0) as f64;
                                            p.1 as f64 + w * (q.1 - p.1) as f64
                                        }
                                        None => d as f64,
                                    }
                                };
                                let i0 = match tr.iter().position(|x| x.1 >= d * 2.0 / 3.0) {
                                    Some(i) => i,
                                    None => continue,
                                };
                                let v0 = tr[i0].2;
                                let vp = tr[i0..]
                                    .iter()
                                    .take_while(|x| x.1 <= d * 5.0 / 6.0)
                                    .map(|x| x.2)
                                    .fold(v0, f32::max);
                                let i1 = i0
                                    + tr[i0..]
                                        .iter()
                                        .position(|x| x.2 >= v0 + 0.95 * (vp - v0))
                                        .unwrap_or(0);
                                let (t0, t1) = (tr[i0].0 as f64, tr[i1].0 as f64);
                                for (&c, val) in &cand {
                                    if 1000 + (c % 10000) / 10 == setup.input.horses[g].chara_id {
                                        continue;
                                    }
                                    let e = loc
                                        .entry((map.course_set_id, st.name().into(), lobby, c))
                                        .or_default();
                                    e.n += 1;
                                    e.win += t1 - t0;
                                    let mut any = false;
                                    for sp in out
                                        .skill_spans
                                        .iter()
                                        .filter(|x| x.horse == g && x.skill_id == c)
                                    {
                                        let s0 = sp.start as f64;
                                        let s1 = sp.end.unwrap_or(f32::MAX) as f64;
                                        let ov = (s1.min(t1) - s0.max(t0)).max(0.0);
                                        let k = 3 * (sp.detail as usize).min(1);
                                        // First-order metres gained. Accel a at time t of the ramp adds a*dt of speed
                                        // that lasts until the ramp would have ended (t1). Target speed counts
                                        // outside the ramp, current speed for the whole effect.
                                        let end = s1.min(tr[tr.len() - 1].0 as f64).max(s0);
                                        let (lo, hi) = (s0.max(t0), s1.min(t1));
                                        if hi > lo {
                                            e.useful +=
                                                val[k] * ((t1 - lo).powi(2) - (t1 - hi).powi(2)) / 2.0;
                                            e.accel_time += ov;
                                        }
                                        e.useful += val[k + 1] * (end - s0 - ov) + val[k + 2] * (end - s0);
                                        if !any {
                                            let j = tr
                                                .iter()
                                                .position(|x| x.0 >= sp.start)
                                                .unwrap_or(tr.len() - 1);
                                            e.pos += (tr[j].1 - d * 2.0 / 3.0) as f64;
                                        }
                                        any = true;
                                    }
                                    e.fired += any as u64;
                                    // Timing screen: does the acceleration start by L + c and still run at/after L?
                                    let big = d as f64 * 2.0 / 3.0;
                                    for (q, c0) in [0.0, 25.0, 50.0].into_iter().enumerate() {
                                        let hit = out.skill_spans.iter().any(|x| {
                                            x.horse == g
                                                && x.skill_id == c
                                                && (val[0] < 0.1 && val[3] < 0.1
                                                    || val[3 * (x.detail as usize).min(1)] >= 0.1
                                                        && at(x.start as f64) <= big + c0 + 2.0
                                                        && x.end.is_none_or(|e| at(e as f64) > big))
                                        });
                                        e.ok[q] += hit as u64;
                                    }
                                }
                            }
                        }
                    }
                    acc.lock().unwrap().extend(loc);
                }
            });
        }
    });
    let mut o = String::from("course,style,runaway_lobby,skill,n,fired,mean_useful,mean_overlap_s,mean_fire_pos,mean_window_s,ok0,ok25,ok50\n");
    for ((c, s, l, k), e) in acc.into_inner().unwrap() {
        let n = e.n as f64;
        o += &format!(
            "{c},{s},{l},{k},{},{},{:.5},{:.4},{:.1},{:.3},{},{},{}\n",
            e.n,
            e.fired,
            e.useful / n,
            e.accel_time / n,
            if e.fired > 0 { e.pos / e.fired as f64 } else { f64::NAN },
            e.win / n,
            e.ok[0],
            e.ok[1],
            e.ok[2]
        );
    }
    std::fs::write(&a[4], o).unwrap();
}
