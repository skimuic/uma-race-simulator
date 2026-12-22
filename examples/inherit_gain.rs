//! Exploratory: direct value of one inherit. The focal runner carries every candidate muted; the paired race unmutes
//! one. Both share seeds, so the finish-time difference is that skill's effect. No placings or points are read.
//!   inherit_gain <study_eq.json> <data_dir> <reps> <threads> <out.csv> <style_skill.csv> <course,course,...|all> [seed block, default 9]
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

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let cfg = DraftConfig::from_json(&std::fs::read_to_string(&a[0]).unwrap()).unwrap();
    let data = GameData::load(Path::new(&a[1]), DataEra::current()).unwrap();
    let reps: usize = a[2].parse().unwrap();
    let threads: usize = a[3].parse().unwrap();
    // style,skill per line: the inherits each style may use
    let mut pool: BTreeMap<String, Vec<i32>> = BTreeMap::new();
    for l in std::fs::read_to_string(&a[5]).unwrap().lines() {
        let (s, c) = l.split_once(',').unwrap();
        pool.entry(s.into()).or_default().push(c.parse().unwrap());
    }
    let want: Vec<i32> = a[6].split(',').filter(|x| *x != "all").map(|x| x.parse().unwrap()).collect();
    let block: u64 = a.get(7).map_or(9, |x| x.parse().unwrap());
    let maps: Vec<_> = cfg.maps.iter().filter(|m| want.is_empty() || want.contains(&m.course_set_id)).collect();
    let styles = [Style::Runaway, Style::Front, Style::Pace, Style::Late, Style::End];
    let jobs = maps.len() * styles.len() * reps;
    let next = AtomicUsize::new(0);
    // (course, style, skill) -> n, sum, sum of squares of seconds saved
    let acc: Mutex<BTreeMap<(i32, &str, i32), (u64, f64, f64)>> = Mutex::new(BTreeMap::new());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                let mut loc: BTreeMap<(i32, &str, i32), (u64, f64, f64)> = BTreeMap::new();
                loop {
                    let j = next.fetch_add(1, Ordering::Relaxed);
                    if j >= jobs {
                        break;
                    }
                    let map = maps[j / reps / styles.len()];
                    let st = styles[j / reps % styles.len()];
                    let cand = &pool[st.name()];
                    let key = (block << 40) + j as u64;
                    let mut rng = Rng::new(key);
                    let can: Vec<usize> = (0..cfg.roster.len())
                        .filter(|&u| cfg.roster[u].builds.contains_key(&st))
                        .collect();
                    let f0 = can[rng.below(can.len())];
                    let mut used = HashSet::from([f0]);
                    let mut f = vec![(f0, st)];
                    while f.len() < 10 {
                        let u = rng.below(cfg.roster.len());
                        let v: Vec<Style> = cfg.roster[u]
                            .builds
                            .keys()
                            .copied()
                            .filter(|&s| s != Style::Runaway)
                            .collect();
                        if v.is_empty() || !used.insert(u) {
                            continue;
                        }
                        f.push((u, v[rng.below(v.len())]));
                    }
                    let run = |on: Option<i32>| -> f64 {
                        let slots = f
                            .iter()
                            .enumerate()
                            .map(|(i, &(u, s))| {
                                let mut h = cfg.roster[u].horse_input_on(
                                    s,
                                    cfg.motivation,
                                    true,
                                    cfg.stat_override.as_ref(),
                                    None,
                                    &data,
                                    map,
                                );
                                if i == 0 {
                                    h.skills
                                        .retain(|k| !(900000..1000000).contains(&k.skill_id));
                                    for &c in cand {
                                        if 1000 + (c % 10000) / 10 != h.chara_id {
                                            h.skills.push(SkillInput { skill_id: c, level: 1 });
                                            if on != Some(c) {
                                                h.muted_skills.push(c);
                                            }
                                        }
                                    }
                                }
                                SlotSpec {
                                    team: if i < 5 { Team::A } else { Team::B },
                                    style: s,
                                    input: h,
                                }
                            })
                            .collect();
                        let setup = build_race_slots(cfg.race_type, map, slots, key);
                        let out = uma_race_sim::sim::simulate(&setup.input, &data);
                        out.results[setup.gate_of_slot[0]].finish_time_raw as f64
                    };
                    let base = run(None);
                    for &c in cand {
                        if 1000 + (c % 10000) / 10 == cfg.roster[f0].chara_id {
                            continue;
                        }
                        let x = base - run(Some(c));
                        let e = loc.entry((map.course_set_id, st.name(), c)).or_default();
                        e.0 += 1;
                        e.1 += x;
                        e.2 += x * x;
                    }
                }
                let mut g = acc.lock().unwrap();
                for (k, v) in loc {
                    let e = g.entry(k).or_default();
                    e.0 += v.0;
                    e.1 += v.1;
                    e.2 += v.2;
                }
            });
        }
    });
    let mut o = String::from("course,style,skill,n,mean_s,se_s\n");
    for ((c, s, k), (n, x, xx)) in acc.into_inner().unwrap() {
        let n1 = n as f64;
        let m = x / n1;
        o += &format!("{c},{s},{k},{n},{m:.5},{:.5}\n", ((xx / n1 - m * m) / n1).sqrt());
    }
    std::fs::write(&a[4], o).unwrap();
}
