//! Uma Drafter 5v5 harness for the Runaway paper. See docs/draft5v5.md.
//!
//!   draft5v5 plan    <config.json>
//!   draft5v5 run     <config.json> --out DIR (--smoke | --pilot | --prereg-tag TAG) [--threads N] [--spot-entry game_data|3.75|5] [--data-dir D]
//!   draft5v5 stamina <config.json> --out DIR [--threads N] [--spot-entry ...] [--data-dir D]
//!   draft5v5 draft   <draft_config.json> --out DIR (--smoke | --pilot | --prereg-tag TAG) [--spot-entry ...] [--data-dir D]
//!   draft5v5 draft-plan <draft_config.json>
//!   draft5v5 study   <draft_config.json> --stage value|select|confirm|main|all|p3team --out DIR (--smoke | --pilot | --prereg-tag TAG) [--data-dir D]
//!   draft5v5 study-plan <draft_config.json>
//!   draft5v5 tune|score|lineups|warp|matches <draft_config.json> --out DIR (--smoke | --pilot | --prereg-tag TAG) [--resume] [--data-dir D]
//!   draft5v5 next-plan <draft_config.json>
//!
//! `run` refuses without `--smoke` (capped at SMOKE_CAP races) or `--prereg-tag` (the frozen design tag, recorded in
//! every output file), so the main grid can't be run by accident before DESIGN.md is pre-registered.

use std::path::{Path, PathBuf};
use std::time::Instant;

use uma_race_sim::data::{DataEra, GameData};
use uma_race_sim::draft::cli::{
    Args, PILOT_SEED_BASE, RuntimeFacts, SMOKE_CAP, check_fresh_out, check_prereg, parse_from,
    prereg_dir, verify_runtime,
};
use uma_race_sim::draft::config::{Config, SpotStruggleEntry, Style};
use uma_race_sim::draft::experiment::{self, Provenance, fnv1a64};
use uma_race_sim::draft::run;

fn parse() -> Result<Args, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    parse_from(&args, threads, Path::new(uma_race_sim::data::DATA_DIR))
}

/// Resolves the run's design tag: `--smoke` (capped) or a `--prereg-tag` checked against `prereg/<tag>.json`.
fn design_tag(a: &Args, planned: u64, config_text: &str) -> Result<String, String> {
    if a.pilot {
        // Pilot: uncapped, but only on the reserved pilot seed range, and labelled so it can't pass as a paper run.
        let ds = match uma_race_sim::draft::draftsim::DraftConfig::from_json(config_text) {
            Ok(c) => uma_race_sim::draft::draftsim::seed_domains(&c),
            Err(_) => experiment::seed_domains(&Config::from_json(config_text)?),
        };
        if let Some((d, s, _)) = ds.iter().find(|(_, s, _)| *s < PILOT_SEED_BASE) {
            return Err(format!(
                "--pilot needs seed_offset >= {PILOT_SEED_BASE} (domain {d} starts at {s}); pilot seeds must stay apart from main runs"
            ));
        }
        let (report, bad) = experiment::seed_audit(&ds);
        if bad > 0 {
            return Err(format!("pilot config fails the seed audit:\n{report}"));
        }
        return Ok("PILOT-calibration (pre-registration pilot, not paper results)".to_string());
    }
    match (a.smoke, &a.prereg) {
        (true, Some(_)) => Err("pass --smoke or --prereg-tag, not both".into()),
        (true, None) if planned > SMOKE_CAP => Err(format!("smoke run plans up to {planned} races, cap is {SMOKE_CAP}")),
        (true, None) => Ok("UNFROZEN-smoke (not for the paper)".to_string()),
        (false, Some(t)) => {
            let h = format!("{:016x}", fnv1a64(config_text.as_bytes()));
            let m = check_prereg(t, &h, &prereg_dir(a.prereg_dir.as_deref()))?;
            // A6b S-32: the binary, data and overrides must be the frozen ones.
            let facts = RuntimeFacts {
                engine_commit: env!("UMA_BUILD_COMMIT").into(),
                engine_dirty: env!("UMA_BUILD_DIRTY").into(),
                data_manifest_fnv64: dir_manifest_hash(&a.data_dir).split_whitespace().next().unwrap_or("").to_string(),
                overrides: a
                    .spot
                    .map(|s| format!("spot_entry={}", serde_json::to_value(s).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or(format!("{s:?}"))))
                    .into_iter()
                    .collect(),
            };
            verify_runtime(&m, &facts)?;
            // Every frozen config sits beside this one with its frozen hash, and their seed ranges are disjoint.
            let dir = a.config.parent().unwrap_or(Path::new("."));
            let mut ranges = Vec::new();
            for (file, want) in &m.configs {
                let text = std::fs::read_to_string(dir.join(file)).map_err(|e| format!("frozen config {file}: {e}"))?;
                let got = format!("{:016x}", fnv1a64(text.as_bytes()));
                if !got.eq_ignore_ascii_case(want) {
                    return Err(format!("frozen config {file}: hash {got} != {want} (edited, or line endings changed)"));
                }
                let ds = match uma_race_sim::draft::draftsim::DraftConfig::from_json(&text) {
                    Ok(c) => uma_race_sim::draft::draftsim::seed_domains(&c),
                    Err(_) => experiment::seed_domains(&Config::from_json(&text)?),
                };
                ranges.extend(ds.into_iter().map(|(d, s, n)| (format!("{file}:{d}"), s, n)));
            }
            let (report, bad) = experiment::seed_audit(&ranges);
            if bad > 0 {
                return Err(format!("frozen configs fail the seed audit:\n{report}"));
            }
            Ok(format!(
                "{t} (design {}@{}, engine {}, analysis {})",
                m.design_repo, m.design_commit, m.engine_commit, m.analysis_commit
            ))
        }
        (false, None) => Err("refusing to run without --smoke, --pilot or --prereg-tag TAG (DESIGN.md must be frozen before main runs)".into()),
    }
}

fn git(args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(env!("CARGO_MANIFEST_DIR"))
        .args(args)
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// Hash over every file under `dir` (sorted relative paths and contents): course paths, course events, skill history,
/// names and the master database together (A5-12).
fn dir_manifest_hash(dir: &Path) -> String {
    fn walk(base: &Path, d: &Path, out: &mut Vec<(String, PathBuf)>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else {
                out.push((
                    p.strip_prefix(base)
                        .unwrap_or(&p)
                        .to_string_lossy()
                        .replace('\\', "/"),
                    p,
                ));
            }
        }
    }
    let mut files = Vec::new();
    walk(dir, dir, &mut files);
    files.sort();
    let mut acc = Vec::new();
    for (rel, p) in &files {
        acc.extend_from_slice(rel.as_bytes());
        acc.push(0);
        acc.extend_from_slice(file_hash(p).as_bytes());
        acc.push(b'\n');
    }
    format!("{:016x} ({} files)", fnv1a64(&acc), files.len())
}

fn file_hash(p: &Path) -> String {
    std::fs::read(p).map_or("missing".into(), |b| format!("{:016x}", fnv1a64(&b)))
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("draft5v5: {e}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<(), String> {
    let a = parse()?;
    let text =
        std::fs::read_to_string(&a.config).map_err(|e| format!("{}: {e}", a.config.display()))?;
    if a.cmd == "draft" || a.cmd == "draft-plan" {
        return draft_main(&a, &text);
    }
    if a.cmd == "study" || a.cmd == "study-plan" {
        return study_main(&a, &text);
    }
    if ["tune", "score", "lineups", "warp", "matches", "next-plan"].contains(&a.cmd.as_str()) {
        return next_main(&a, &text);
    }
    if a.cmd == "seeds" {
        return seeds_main(&a);
    }
    if a.cmd == "std-stamina" {
        return std_stamina_main(&a, &text);
    }
    let mut cfg = Config::from_json(&text)?;
    if let Some(s) = a.spot {
        cfg.spot_struggle_entry = s;
    }
    let plan = experiment::plan(&cfg)?;
    if a.cmd == "plan" {
        println!("race cells {}, races {}", plan.race_cells, plan.race_races);
        println!(
            "match cells {}, races at most {}",
            plan.match_cells, plan.match_races_max
        );
        println!(
            "counterfactual races {}, rng intervention races {}",
            plan.counterfactual_races, plan.rng_intervention_races
        );
        println!(
            "total races at most {} (stamina solver at most {})",
            plan.total_max(),
            plan.stamina_races_max
        );
        return Ok(());
    }
    let out = a.out.clone().ok_or("--out DIR is required")?;
    let design_tag = match &a.cmd[..] {
        "stamina" => match &a.prereg {
            Some(_) => design_tag(&a, 0, &text)?,
            None => "UNFROZEN (stamina calibration)".into(),
        },
        "run" => design_tag(&a, plan.total_max(), &text)?,
        c => return Err(format!("unknown command {c}")),
    };
    if !a.resume {
        check_fresh_out(&out)?;
    } else if !out.join(experiment::RUN_HEADER_FILE).exists() {
        return Err(format!("--resume: {} holds no chunked run", out.display()));
    }

    let (data, mut prov) = load_and_provenance(
        &a,
        &text,
        &design_tag,
        &cfg.label,
        &cfg.data_label,
        cfg.era_date.as_deref(),
        cfg.spot_struggle_entry,
    )?;
    prov.push(
        "rules",
        format!(
            "points={:?} target={} max_races={} team_size={}",
            cfg.rules.points, cfg.rules.target, cfg.rules.max_races, cfg.rules.team_size
        ),
    );
    prov.push("race_type", cfg.race_type);
    prov.push("base_seed", cfg.base_seed);
    run::check_skills_known(
        &data,
        Style::ALL.iter().flat_map(|&st| {
            cfg.builds
                .get(st)
                .skills
                .iter()
                .map(move |k| (st.name(), k.id))
        }),
    )?;

    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    std::fs::write(out.join("config.json"), &text).map_err(|e| e.to_string())?;
    let t = Instant::now();
    if a.cmd == "stamina" {
        let rows = experiment::solve_stamina(&cfg, &data, a.threads)?;
        let mut s = prov.header();
        s.push_str("course,style,stamina,share,n\n");
        for r in &rows {
            s.push_str(&format!(
                "{},{},{},{:.4},{}\n",
                r.course,
                r.style.name(),
                r.stamina.map_or("none".into(), |v| v.to_string()),
                r.share,
                r.n
            ));
        }
        std::fs::write(out.join("stamina.csv"), s).map_err(|e| e.to_string())?;
        println!(
            "stamina: {} rows in {:.1}s -> {}",
            rows.len(),
            t.elapsed().as_secs_f64(),
            out.join("stamina.csv").display()
        );
    } else if let Some(chunks) = a.chunks {
        let cells = (plan.race_cells + plan.match_cells) as f64 / chunks as f64;
        if cells < 4.0 * a.threads as f64 {
            eprintln!(
                "note: about {cells:.0} cells per chunk for {} threads; fewer chunks keep every thread busy",
                a.threads
            );
        }
        let n = experiment::run_chunked(&cfg, &data, &prov, &out, a.threads, chunks, a.only, |k, n, races, secs| {
            let done = std::fs::read_dir(out.join("chunks")).map_or(0, |d| d.filter_map(|e| e.ok()).filter(|e| !e.file_name().to_string_lossy().ends_with(".tmp")).count());
            println!(
                "chunk {}/{n}: {races} races in {secs:.1}s ({:.3} ms/race wall); {done}/{n} chunks done, about {:.1} h left at this pace",
                k + 1,
                secs * 1e3 / races.max(1) as f64,
                secs * (n - done) as f64 / 3600.0
            );
        })
        .map_err(|e| e.to_string())?;
        let secs = t.elapsed().as_secs_f64();
        println!(
            "{n} races this session in {secs:.1}s ({} threads), merged -> {}",
            a.threads,
            out.display()
        );
        prov.push("chunks", chunks);
        report_missing(&out, chunks);
    } else {
        let n = experiment::run(&cfg, &data, &prov, &out, a.threads).map_err(|e| e.to_string())?;
        let secs = t.elapsed().as_secs_f64();
        println!(
            "{n} races in {secs:.1}s ({:.2} ms/race wall, {} threads) -> {}",
            secs * 1e3 / n.max(1) as f64,
            a.threads,
            out.display()
        );
    }
    std::fs::write(out.join("provenance.txt"), prov.header()).map_err(|e| e.to_string())?;
    Ok(())
}

/// Loads game data with the spot struggle switch applied and starts the provenance header.
fn load_and_provenance(
    a: &Args,
    text: &str,
    design_tag: &str,
    label: &str,
    data_label: &str,
    era_date: Option<&str>,
    spot: SpotStruggleEntry,
) -> Result<(GameData, Provenance), String> {
    let era = match era_date {
        None => DataEra::current(),
        Some(d) => DataEra::for_date(d)?,
    };
    let mut data = GameData::load(&a.data_dir, era)?;
    let game_gap = data.param.CompeteTop.DistanceGap1;
    let gap = run::apply_spot_struggle(&mut data, spot);
    let mut prov = Provenance::default();
    prov.push("label", label);
    prov.push("command", &a.cmd);
    prov.push("design_tag", design_tag);
    prov.push("engine_commit", env!("UMA_BUILD_COMMIT"));
    prov.push("engine_dirty", env!("UMA_BUILD_DIRTY"));
    prov.push(
        "checkout_commit_at_run",
        git(&["rev-parse", "HEAD"]).unwrap_or("unknown".into()),
    );
    prov.push(
        "executable_fnv64",
        std::env::current_exe().map_or("unknown".into(), |p| file_hash(&p)),
    );
    prov.push("data_dir_manifest_fnv64", dir_manifest_hash(&a.data_dir));
    prov.push("data_label", data_label);
    prov.push(
        "data_master_sim_db_fnv64",
        file_hash(&a.data_dir.join("master_sim.db")),
    );
    prov.push(
        "data_paramdefine_fnv64",
        file_hash(&a.data_dir.join("race_paramdefine.json")),
    );
    prov.push("era", era_date.unwrap_or("current"));
    prov.push("spot_struggle_entry", format!("{spot:?}"));
    prov.push("spot_struggle_entry_gap_m", gap);
    prov.push("spot_struggle_entry_gap_game_data_m", game_gap);
    prov.push(
        "spot_struggle_exit_gap_m",
        data.param.CompeteTop.DistanceGap2,
    );
    prov.push("seed_scheme", "race key = alloc_key(base_seed, seed index): engine seed = permute31(index) (Feistel, fixed key), low 33 bits = splitmix64 of (base_seed, index) for gates and popularity; index ranges per domain from seed_offset; see docs/draft5v5.md");
    prov.push("config_fnv64", format!("{:016x}", fnv1a64(text.as_bytes())));
    prov.push("config_file", a.config.display());
    Ok((data, prov))
}

/// `seeds <cfg> [--against other.json]...`: audits the seed-index ranges of one or more configs (stages) together
/// (A6b S-29). Fails when ranges overlap or pass 2^31.
/// Calibration for the standardized-stats arm: solves `stat_override.stamina` and writes `<out>/std_stamina.csv`
/// plus `<out>/<config name>` with the table filled in (cells with no solution get `solver.max`, flagged in the CSV).
/// This is a pre-freeze calibration step; its output config is what gets frozen.
fn std_stamina_main(a: &Args, text: &str) -> Result<(), String> {
    use uma_race_sim::draft::draftsim::{self, DraftConfig};
    let mut cfg = DraftConfig::from_json(text)?;
    if cfg.stat_override.is_none() {
        return Err("config has no stat_override block".into());
    }
    let out = a.out.clone().ok_or("--out DIR is required")?;
    check_fresh_out(&out)?;
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let (data, prov) = load_and_provenance(
        a,
        text,
        "CALIBRATION std-stamina (pre-freeze, not paper results)",
        &cfg.label,
        &cfg.data_label,
        cfg.era_date.as_deref(),
        cfg.spot_struggle_entry,
    )?;
    let t = Instant::now();
    let rows = draftsim::solve_std_stamina(&cfg, &data, a.threads)?;
    let mut csv = prov.header();
    csv.push_str("course_set_id,map,style,stamina,solved,share,n\n");
    let o = cfg.stat_override.as_mut().unwrap();
    let max = o.solver.max;
    for r in &rows {
        csv.push_str(&format!(
            "{},{},{},{},{},{:.4},{}\n",
            r.course_set_id,
            r.map,
            r.style.name(),
            r.stamina.unwrap_or(max),
            r.stamina.is_some(),
            r.share,
            r.n
        ));
        o.stamina
            .entry(r.course_set_id)
            .or_default()
            .insert(r.style, r.stamina.unwrap_or(max));
    }
    std::fs::write(out.join("std_stamina.csv"), csv).map_err(|e| e.to_string())?;
    let name = a.config.file_name().ok_or("bad config path")?;
    let mut js = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
    js.push('\n');
    std::fs::write(out.join(name), js).map_err(|e| e.to_string())?;
    println!(
        "std-stamina: {} cells ({} unsolved) in {:.1}s -> {}",
        rows.len(),
        rows.iter().filter(|r| r.stamina.is_none()).count(),
        t.elapsed().as_secs_f64(),
        out.display()
    );
    Ok(())
}

fn seeds_main(a: &Args) -> Result<(), String> {
    use uma_race_sim::draft::draftsim::{self, DraftConfig};
    let mut domains = Vec::new();
    for p in std::iter::once(&a.config).chain(&a.against) {
        let text = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let name = p
            .file_stem()
            .map_or("config".into(), |s| s.to_string_lossy().into_owned());
        let ds = match DraftConfig::from_json(&text) {
            Ok(c) => draftsim::seed_domains(&c),
            Err(_) => experiment::seed_domains(&Config::from_json(&text)?),
        };
        domains.extend(
            ds.into_iter()
                .map(|(d, s, n)| (format!("{name}:{d}"), s, n)),
        );
    }
    let (report, bad) = experiment::seed_audit(&domains);
    print!("{report}");
    if bad > 0 {
        return Err(format!(
            "{bad} seed-range problems; give overlapping stages disjoint seed_offset ranges"
        ));
    }
    Ok(())
}

/// After a partial (`--only`) run: says which chunks are still missing before the merge can happen.
fn report_missing(out: &Path, n: usize) {
    let missing = experiment::missing_chunks(&out.join("chunks"), n);
    if missing > 0 {
        println!(
            "{missing} of {n} chunks are not here yet. Copy the other machine's chunks/NNNN folders into {} and run again with --resume to merge.",
            out.join("chunks").display()
        );
    }
}

fn draft_main(a: &Args, text: &str) -> Result<(), String> {
    use uma_race_sim::draft::draftsim::{self, DraftConfig};
    let mut cfg = DraftConfig::from_json(text)?;
    if let Some(s) = a.spot {
        cfg.spot_struggle_entry = s;
    }
    let planned = draftsim::plan(&cfg);
    if a.cmd == "draft-plan" {
        println!("races at most {planned}");
        return Ok(());
    }
    let design_tag = design_tag(a, planned, text)?;
    let out = a.out.clone().ok_or("--out DIR is required")?;
    if !a.resume {
        check_fresh_out(&out)?;
    } else if !out.join(experiment::RUN_HEADER_FILE).exists() {
        return Err(format!("--resume: {} holds no chunked run", out.display()));
    }
    let (data, mut prov) = load_and_provenance(
        a,
        text,
        &design_tag,
        &cfg.label,
        &cfg.data_label,
        cfg.era_date.as_deref(),
        cfg.spot_struggle_entry,
    )?;
    prov.push(
        "rules",
        format!(
            "points={:?} target={} max_races={} team_size={}",
            cfg.rules.points, cfg.rules.target, cfg.rules.max_races, cfg.rules.team_size
        ),
    );
    run::check_skills_known(
        &data,
        cfg.roster.iter().flat_map(|u| {
            u.builds
                .values()
                .flat_map(move |b| b.skills.iter().map(move |k| (u.name.as_str(), k.id)))
        }),
    )?;
    prov.push("motivation", cfg.motivation);
    prov.push("roster_model", &cfg.roster_model);
    prov.push("first_side", format!("{:?}", cfg.first_side));
    prov.push("arabian_rule", format!("{:?}", cfg.map_rules.arabian));
    prov.push(
        "tiebreaker_weights",
        format!(
            "exclude_dirt_sprint={} dirt_weight={}",
            cfg.tiebreaker_weights.exclude_dirt_sprint, cfg.tiebreaker_weights.dirt_weight
        ),
    );
    prov.push("map_reference", format!("{:?}", cfg.map_reference));
    prov.push("map_edge", format!("{:?}", cfg.map_edge));
    prov.push(
        "conditions",
        if cfg.conditions.is_empty() {
            "fixed per map".to_string()
        } else {
            format!(
                "{} weighted rows, drawn per (match, map)",
                cfg.conditions.len()
            )
        },
    );
    prov.push("race_type", cfg.race_type);
    prov.push("base_seed", cfg.base_seed);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    std::fs::write(out.join("config.json"), text).map_err(|e| e.to_string())?;
    let t = Instant::now();
    let n = draftsim::run_draft_chunked(
        &cfg,
        &data,
        &prov,
        &out,
        a.threads,
        a.chunks,
        a.only,
        |k, n, races, secs| {
            println!(
                "chunk {}/{n}: {races} races in {secs:.1}s; about {:.1} h left at this pace",
                k + 1,
                secs * (n - k - 1) as f64 / 3600.0
            );
        },
    )
    .map_err(|e| e.to_string())?;
    if let Some(c) = a.chunks {
        prov.push("chunks", c);
        report_missing(&out, c);
    }
    println!(
        "draft: {n} races in {:.1}s -> {}",
        t.elapsed().as_secs_f64(),
        out.display()
    );
    std::fs::write(out.join("provenance.txt"), prov.header()).map_err(|e| e.to_string())?;
    Ok(())
}

fn study_main(a: &Args, text: &str) -> Result<(), String> {
    use uma_race_sim::draft::draftsim::{self, DraftConfig};
    use uma_race_sim::draft::study;
    let mut cfg = DraftConfig::from_json(text)?;
    if cfg.study.is_none() {
        return Err("config has no study block".into());
    }
    if let Some(s) = a.spot {
        cfg.spot_struggle_entry = s;
    }
    if a.cmd == "study-plan" {
        for s in ["value", "select", "confirm", "main"] {
            println!("{s}: races at most {}", study::plan(&cfg, s));
        }
        let (report, _) = experiment::seed_audit(&draftsim::seed_domains(&cfg));
        print!("{report}");
        return Ok(());
    }
    let stage = a
        .stage
        .clone()
        .ok_or("--stage value|select|confirm|main|all|p3team is required")?;
    let design_tag = design_tag(a, study::plan(&cfg, &stage), text)?;
    let out = a.out.clone().ok_or("--out DIR is required")?;
    if stage == "value" || stage == "all" {
        check_fresh_out(&out)?;
    }
    let (data, mut prov) = load_and_provenance(
        a,
        text,
        &design_tag,
        &cfg.label,
        &cfg.data_label,
        cfg.era_date.as_deref(),
        cfg.spot_struggle_entry,
    )?;
    run::check_skills_known(
        &data,
        cfg.roster.iter().flat_map(|u| {
            u.builds
                .values()
                .flat_map(move |b| b.skills.iter().map(move |k| (u.name.as_str(), k.id)))
        }),
    )?;
    prov.push("motivation", cfg.motivation);
    prov.push("roster_model", &cfg.roster_model);
    prov.push("race_type", cfg.race_type);
    prov.push("base_seed", cfg.base_seed);
    let t = Instant::now();
    if !out.exists() {
        std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    }
    if !out.join("config.json").exists() {
        std::fs::write(out.join("config.json"), text).map_err(|e| e.to_string())?;
    }
    study::run_stage(&cfg, &data, &prov, &out, a.threads, &stage).map_err(|e| e.to_string())?;
    println!(
        "study {stage}: {:.1}s -> {}",
        t.elapsed().as_secs_f64(),
        out.display()
    );
    Ok(())
}

/// Next-version tools (docs/next-version.md). Finished steps are kept in `--out`; `--resume` carries on from them.
fn next_main(a: &Args, text: &str) -> Result<(), String> {
    use uma_race_sim::draft::draftsim::{self, DraftConfig};
    use uma_race_sim::draft::{next, warp};
    let mut cfg = DraftConfig::from_json(text)?;
    if cfg.next.is_none() {
        return Err("config has no next block".into());
    }
    if let Some(s) = a.spot {
        cfg.spot_struggle_entry = s;
    }
    if a.cmd == "next-plan" {
        for t in ["tune", "score", "lineups", "warp", "matches"] {
            println!("{t}: races at most {}", next::plan(&cfg, t));
        }
        let (report, _) = experiment::seed_audit(&draftsim::seed_domains(&cfg));
        print!("{report}");
        return Ok(());
    }
    let design_tag = design_tag(a, next::plan(&cfg, &a.cmd), text)?;
    let out = a.out.clone().ok_or("--out DIR is required")?;
    // `warp` reads the files of `score`, and `matches` those of both, so these tools can share a folder.
    let hf = out.join(format!("run_header_{}.txt", a.cmd));
    let others: Vec<_> = ["tune", "score", "lineups", "warp", "matches"]
        .iter()
        .map(|c| out.join(format!("run_header_{c}.txt")))
        .filter(|p| p.exists())
        .collect();
    if !a.resume {
        if hf.exists() {
            return Err(format!(
                "{} already holds a {} run (--resume continues it)",
                out.display(),
                a.cmd
            ));
        }
        if others.is_empty() {
            check_fresh_out(&out)?;
        }
    }
    let (data, mut prov) = load_and_provenance(
        a,
        text,
        &design_tag,
        &cfg.label,
        &cfg.data_label,
        cfg.era_date.as_deref(),
        cfg.spot_struggle_entry,
    )?;
    prov.push("motivation", cfg.motivation);
    prov.push("roster_model", &cfg.roster_model);
    prov.push("race_type", cfg.race_type);
    prov.push("base_seed", cfg.base_seed);
    prov.push("tool", &a.cmd);
    let eq = cfg.stat_override.as_ref().and_then(|o| o.equal.as_ref());
    let tuned = cfg.next.as_ref().and_then(|n| n.tune.as_ref());
    run::check_skills_known(
        &data,
        eq.into_iter()
            .flat_map(|e| e.kits.iter().flatten().map(|k| ("kit", k[0])))
            .chain(
                tuned
                    .into_iter()
                    .flat_map(|t| t.book.skills.keys().map(|&k| ("skill book", k))),
            ),
    )?;
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    // Everything in a folder comes from the same config, binary and data.
    let header = prov.header();
    let shared = |h: &str| -> Vec<String> {
        h.lines()
            .filter(|l| !l.starts_with("# command=") && !l.starts_with("# tool="))
            .map(String::from)
            .collect()
    };
    for p in &others {
        let h = std::fs::read_to_string(p).map_err(|e| e.to_string())?;
        if shared(&h) != shared(&header) {
            return Err(format!(
                "{} was started with another config, binary or data",
                out.display()
            ));
        }
    }
    if !hf.exists() {
        std::fs::write(out.join("config.json"), text).map_err(|e| e.to_string())?;
        std::fs::write(&hf, &header).map_err(|e| e.to_string())?;
    }
    let t = Instant::now();
    let hash = format!("{:016x}", fnv1a64(header.as_bytes()));
    match a.cmd.as_str() {
        "tune" => next::tune(&cfg, &data, &header, &hash, &out, a.threads)?,
        "score" => next::score(&cfg, &data, &header, &out, a.threads)?,
        "lineups" => warp::lineups(&cfg, &data, &header, &out, a.threads)?,
        "warp" => warp::warp(&cfg, &data, &header, &out, a.threads)?,
        _ => warp::matches(&cfg, &data, &header, &out, a.threads)?,
    }
    println!(
        "{}: {:.1}s -> {}",
        a.cmd,
        t.elapsed().as_secs_f64(),
        out.display()
    );
    Ok(())
}
