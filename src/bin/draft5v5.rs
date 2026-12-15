//! Uma Drafter 5v5 harness for the Runaway paper. See docs/draft5v5.md.
//!
//!   draft5v5 plan    <config.json>
//!   draft5v5 run     <config.json> --out DIR (--smoke | --prereg-tag TAG) [--threads N] [--spot-entry game_data|3.75|5] [--data-dir D]
//!   draft5v5 stamina <config.json> --out DIR [--threads N] [--spot-entry ...] [--data-dir D]
//!   draft5v5 draft   <draft_config.json> --out DIR (--smoke | --prereg-tag TAG) [--spot-entry ...] [--data-dir D]
//!   draft5v5 draft-plan <draft_config.json>
//!
//! `run` refuses without `--smoke` (capped at SMOKE_CAP races) or `--prereg-tag` (the frozen design tag, recorded in
//! every output file), so the main grid can't be run by accident before DESIGN.md is pre-registered.

use std::path::{Path, PathBuf};
use std::time::Instant;

use uma_race_sim::data::{DataEra, GameData};
use uma_race_sim::draft::config::{Config, SpotStruggleEntry};
use uma_race_sim::draft::experiment::{self, Provenance, fnv1a64};
use uma_race_sim::draft::run;

const SMOKE_CAP: u64 = 50_000;

struct Args {
    cmd: String,
    config: PathBuf,
    out: Option<PathBuf>,
    threads: usize,
    spot: Option<SpotStruggleEntry>,
    smoke: bool,
    prereg: Option<String>,
    data_dir: PathBuf,
}

fn parse() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let cmd = it.next().ok_or("usage: draft5v5 plan|run|stamina <config.json> [options]")?;
    let config = PathBuf::from(it.next().ok_or("missing config path")?);
    let mut a = Args {
        cmd,
        config,
        out: None,
        threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
        spot: None,
        smoke: false,
        prereg: None,
        data_dir: PathBuf::from(uma_race_sim::data::DATA_DIR),
    };
    while let Some(f) = it.next() {
        let mut val = || it.next().ok_or(format!("{f} needs a value"));
        match f.as_str() {
            "--out" => a.out = Some(PathBuf::from(val()?)),
            "--threads" => a.threads = val()?.parse().map_err(|e| format!("--threads: {e}"))?,
            "--spot-entry" => a.spot = Some(SpotStruggleEntry::parse(&val()?)?),
            "--smoke" => a.smoke = true,
            "--prereg-tag" => a.prereg = Some(val()?),
            "--data-dir" => a.data_dir = PathBuf::from(val()?),
            _ => return Err(format!("unknown option {f}")),
        }
    }
    Ok(a)
}

fn git(args: &[&str]) -> Option<String> {
    let o = std::process::Command::new("git").arg("-C").arg(env!("CARGO_MANIFEST_DIR")).args(args).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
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
    let text = std::fs::read_to_string(&a.config).map_err(|e| format!("{}: {e}", a.config.display()))?;
    if a.cmd == "draft" || a.cmd == "draft-plan" {
        return draft_main(&a, &text);
    }
    let mut cfg = Config::from_json(&text)?;
    if let Some(s) = a.spot {
        cfg.spot_struggle_entry = s;
    }
    let plan = experiment::plan(&cfg)?;
    if a.cmd == "plan" {
        println!("race cells {}, races {}", plan.race_cells, plan.race_races);
        println!("match cells {}, races at most {}", plan.match_cells, plan.match_races_max);
        println!("total races at most {}", plan.total_max());
        return Ok(());
    }
    let out = a.out.clone().ok_or("--out DIR is required")?;
    let design_tag = match (&a.cmd[..], a.smoke, &a.prereg) {
        ("stamina", _, t) => t.clone().unwrap_or_else(|| "UNFROZEN (stamina calibration)".into()),
        (_, _, _) if a.cmd != "run" => return Err(format!("unknown command {}", a.cmd)),
        ("run", true, Some(_)) => return Err("pass --smoke or --prereg-tag, not both".into()),
        ("run", true, None) => {
            if plan.total_max() > SMOKE_CAP {
                return Err(format!("smoke run plans up to {} races, cap is {SMOKE_CAP}", plan.total_max()));
            }
            "UNFROZEN-smoke (not for the paper)".to_string()
        }
        ("run", false, Some(t)) => t.clone(),
        _ => return Err("refusing to run without --smoke or --prereg-tag TAG (DESIGN.md must be frozen before main runs)".into()),
    };

    let (data, mut prov) = load_and_provenance(&a, &text, &design_tag, &cfg.label, &cfg.data_label, cfg.era_date.as_deref(), cfg.spot_struggle_entry)?;
    prov.push("rules", format!("points={:?} target={} max_races={} team_size={}", cfg.rules.points, cfg.rules.target, cfg.rules.max_races, cfg.rules.team_size));
    prov.push("race_type", cfg.race_type);
    prov.push("base_seed", cfg.base_seed);

    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    std::fs::write(out.join("config.json"), &text).map_err(|e| e.to_string())?;
    let t = Instant::now();
    if a.cmd == "stamina" {
        let rows = experiment::solve_stamina(&cfg, &data, a.threads)?;
        let mut s = prov.header();
        s.push_str("course,style,stamina,share,n\n");
        for r in &rows {
            s.push_str(&format!("{},{},{},{:.4},{}\n", r.course, r.style.name(), r.stamina.map_or("none".into(), |v| v.to_string()), r.share, r.n));
        }
        std::fs::write(out.join("stamina.csv"), s).map_err(|e| e.to_string())?;
        println!("stamina: {} rows in {:.1}s -> {}", rows.len(), t.elapsed().as_secs_f64(), out.join("stamina.csv").display());
    } else {
        let n = experiment::run(&cfg, &data, &prov, &out, a.threads).map_err(|e| e.to_string())?;
        let secs = t.elapsed().as_secs_f64();
        println!("{n} races in {secs:.1}s ({:.2} ms/race wall, {} threads) -> {}", secs * 1e3 / n.max(1) as f64, a.threads, out.display());
    }
    std::fs::write(out.join("provenance.txt"), prov.header()).map_err(|e| e.to_string())?;
    Ok(())
}

/// Loads game data with the spot struggle switch applied and starts the provenance header.
fn load_and_provenance(a: &Args, text: &str, design_tag: &str, label: &str, data_label: &str, era_date: Option<&str>, spot: SpotStruggleEntry) -> Result<(GameData, Provenance), String> {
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
    prov.push("engine_commit", git(&["rev-parse", "HEAD"]).unwrap_or("unknown".into()));
    prov.push("engine_dirty", git(&["status", "--porcelain", "--", "src", "data", "Cargo.toml", "Cargo.lock"]).map_or("unknown".into(), |s| (!s.is_empty()).to_string()));
    prov.push("data_label", data_label);
    prov.push("data_master_sim_db_fnv64", file_hash(&a.data_dir.join("master_sim.db")));
    prov.push("data_paramdefine_fnv64", file_hash(&a.data_dir.join("race_paramdefine.json")));
    prov.push("era", era_date.unwrap_or("current"));
    prov.push("spot_struggle_entry", format!("{spot:?}"));
    prov.push("spot_struggle_entry_gap_m", gap);
    prov.push("spot_struggle_entry_gap_game_data_m", game_gap);
    prov.push("spot_struggle_exit_gap_m", data.param.CompeteTop.DistanceGap2);
    prov.push("seed_scheme", "splitmix64 race_key(base_seed, tag, i, j, 0); engine seed = key>>33 & 0x7fffffff; see docs/draft5v5.md");
    prov.push("config_fnv64", format!("{:016x}", fnv1a64(text.as_bytes())));
    prov.push("config_file", a.config.display());
    Ok((data, prov))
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
    let design_tag = match (a.smoke, &a.prereg) {
        (true, Some(_)) => return Err("pass --smoke or --prereg-tag, not both".into()),
        (true, None) if planned > SMOKE_CAP => return Err(format!("smoke run plans up to {planned} races, cap is {SMOKE_CAP}")),
        (true, None) => "UNFROZEN-smoke (not for the paper)".to_string(),
        (false, Some(t)) => t.clone(),
        (false, None) => return Err("refusing to run without --smoke or --prereg-tag TAG".into()),
    };
    let out = a.out.clone().ok_or("--out DIR is required")?;
    let (data, mut prov) = load_and_provenance(a, text, &design_tag, &cfg.label, &cfg.data_label, cfg.era_date.as_deref(), cfg.spot_struggle_entry)?;
    prov.push("rules", format!("points={:?} target={} max_races={} team_size={}", cfg.rules.points, cfg.rules.target, cfg.rules.max_races, cfg.rules.team_size));
    prov.push("motivation", cfg.motivation);
    prov.push("race_type", cfg.race_type);
    prov.push("base_seed", cfg.base_seed);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    std::fs::write(out.join("config.json"), text).map_err(|e| e.to_string())?;
    let t = Instant::now();
    let n = draftsim::run_all(&cfg, &data, &prov, &out, a.threads).map_err(|e| e.to_string())?;
    println!("draft: {n} races in {:.1}s -> {}", t.elapsed().as_secs_f64(), out.display());
    std::fs::write(out.join("provenance.txt"), prov.header()).map_err(|e| e.to_string())?;
    Ok(())
}
