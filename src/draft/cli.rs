//! Command-line parsing and the pre-registration guard for `draft5v5` (kept in the library so it can be tested, A5-01).

use std::path::{Path, PathBuf};

use crate::draft::config::SpotStruggleEntry;

/// Races a `--smoke` run may plan at most.
pub const SMOKE_CAP: u64 = 50_000;

#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub cmd: String,
    pub config: PathBuf,
    pub out: Option<PathBuf>,
    pub threads: usize,
    pub spot: Option<SpotStruggleEntry>,
    pub smoke: bool,
    pub prereg: Option<String>,
    pub data_dir: PathBuf,
    /// `run` and `draft`: split the cells into this many chunks, each checkpointed under `<out>/chunks/`.
    pub chunks: Option<usize>,
    /// `--only A..B`: run chunks A..B (0-based, B exclusive) of a chunked run, to split it over machines.
    pub only: Option<(usize, usize)>,
    /// `seeds`: more configs (other stages) whose seed domains are audited together with this one.
    pub against: Vec<PathBuf>,
    /// `run --chunks N --resume`: continue a chunked run in an existing `--out`, skipping finished chunks.
    pub resume: bool,
}

/// Parses `args` (without the program name). An option's value may not be empty or start with `-`, so
/// `--prereg-tag --smoke` is an error instead of a tag named "--smoke".
pub fn parse_from(
    args: &[String],
    default_threads: usize,
    default_data_dir: &Path,
) -> Result<Args, String> {
    let mut it = args.iter();
    let cmd = it
        .next()
        .ok_or("usage: draft5v5 plan|run|stamina|draft|draft-plan|seeds <config.json> [options]")?
        .clone();
    let config = PathBuf::from(it.next().ok_or("missing config path")?);
    let mut a = Args {
        cmd,
        config,
        out: None,
        threads: default_threads,
        spot: None,
        smoke: false,
        prereg: None,
        data_dir: default_data_dir.to_path_buf(),
        chunks: None,
        resume: false,
        against: Vec::new(),
        only: None,
    };
    while let Some(f) = it.next() {
        let mut val = || -> Result<String, String> {
            let v = it.next().ok_or(format!("{f} needs a value"))?;
            if v.is_empty() || v.starts_with('-') {
                return Err(format!("{f} needs a value, got {v:?}"));
            }
            Ok(v.clone())
        };
        match f.as_str() {
            "--out" => a.out = Some(PathBuf::from(val()?)),
            "--threads" => a.threads = val()?.parse().map_err(|e| format!("--threads: {e}"))?,
            "--spot-entry" => a.spot = Some(SpotStruggleEntry::parse(&val()?)?),
            "--smoke" => a.smoke = true,
            "--prereg-tag" => {
                if a.prereg.is_some() {
                    return Err("--prereg-tag given twice".into());
                }
                a.prereg = Some(val()?)
            }
            "--data-dir" => a.data_dir = PathBuf::from(val()?),
            "--chunks" => {
                let n: usize = val()?.parse().map_err(|e| format!("--chunks: {e}"))?;
                if n == 0 {
                    return Err("--chunks must be >= 1".into());
                }
                a.chunks = Some(n)
            }
            "--resume" => a.resume = true,
            "--only" => {
                let v = val()?;
                let (x, y) = v.split_once("..").ok_or("--only wants A..B, e.g. 0..20")?;
                let (x, y): (usize, usize) = (
                    x.parse().map_err(|e| format!("--only: {e}"))?,
                    y.parse().map_err(|e| format!("--only: {e}"))?,
                );
                if x >= y {
                    return Err("--only A..B needs A < B".into());
                }
                a.only = Some((x, y))
            }
            "--against" => a.against.push(PathBuf::from(val()?)),
            _ => return Err(format!("unknown option {f}")),
        }
    }
    if a.smoke && a.prereg.is_some() {
        return Err("pass --smoke or --prereg-tag, not both".into());
    }
    if (a.chunks.is_some() || a.resume) && a.cmd != "run" && a.cmd != "draft" {
        return Err("--chunks and --resume are for `run` and `draft` only".into());
    }
    if a.only.is_some_and(|(_, b)| a.chunks.is_none_or(|n| b > n)) {
        return Err("--only A..B needs --chunks N with B <= N".into());
    }
    if a.resume && a.chunks.is_none() {
        return Err("--resume needs --chunks N (the same N as the first start)".into());
    }
    Ok(a)
}

/// The frozen-design manifest `prereg/<tag>.json`: the tag, the paper repository commit that holds the frozen
/// DESIGN.md, and the FNV-1a 64 hash of every config file allowed under it.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreregManifest {
    pub tag: String,
    pub design_repo: String,
    pub design_commit: String,
    /// Config file name -> fnv1a64 hex of its bytes.
    pub configs: std::collections::BTreeMap<String, String>,
}

/// A tag is `prereg-v<N>`.
pub fn valid_tag(tag: &str) -> bool {
    tag.strip_prefix("prereg-v")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Checks a main-run tag against `manifest_dir/<tag>.json`: the tag is well formed, the manifest exists and names it,
/// its design commit is a full 40-hex hash, and the config's hash is one of the frozen configs. Returns the manifest.
pub fn check_prereg(
    tag: &str,
    config_fnv64_hex: &str,
    manifest_dir: &Path,
) -> Result<PreregManifest, String> {
    if !valid_tag(tag) {
        return Err(format!("--prereg-tag {tag:?}: expected prereg-v<N>"));
    }
    let p = manifest_dir.join(format!("{tag}.json"));
    let text = std::fs::read_to_string(&p)
        .map_err(|e| format!("{}: {e} (no frozen manifest for {tag})", p.display()))?;
    let m: PreregManifest =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    if m.tag != tag {
        return Err(format!("{}: tag {:?} != {tag:?}", p.display(), m.tag));
    }
    if m.design_commit.len() != 40 || !m.design_commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "{}: design_commit must be a full 40-hex commit",
            p.display()
        ));
    }
    if !m
        .configs
        .values()
        .any(|h| h.eq_ignore_ascii_case(config_fnv64_hex))
    {
        return Err(format!(
            "config hash {config_fnv64_hex} is not frozen under {tag} ({})",
            p.display()
        ));
    }
    Ok(m)
}

/// Output directories must be new or empty, so stale files from an earlier run can't sit beside a new one (A5-18).
pub fn check_fresh_out(out: &Path) -> Result<(), String> {
    match std::fs::read_dir(out) {
        Err(_) => Ok(()),
        Ok(mut d) => {
            if d.next().is_some() {
                Err(format!(
                    "{} is not empty; use a new output directory",
                    out.display()
                ))
            } else {
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_options_are_checked() {
        let q = |v: &[&str]| {
            parse_from(
                &v.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
                4,
                Path::new("data"),
            )
        };
        let a = q(&["run", "c.json", "--chunks", "40", "--resume", "--smoke"]).unwrap();
        assert_eq!((a.chunks, a.resume), (Some(40), true));
        assert!(q(&["run", "c.json", "--chunks", "0"]).is_err());
        assert!(q(&["run", "c.json", "--resume"]).is_err());
        assert!(q(&["draft", "c.json", "--chunks", "4"]).is_ok());
        assert!(q(&["stamina", "c.json", "--chunks", "4"]).is_err());
        assert_eq!(
            q(&["run", "c.json", "--chunks", "40", "--only", "0..20"])
                .unwrap()
                .only,
            Some((0, 20))
        );
        assert!(q(&["run", "c.json", "--chunks", "40", "--only", "20..41"]).is_err());
        assert!(q(&["run", "c.json", "--only", "0..2"]).is_err());
    }

    fn p(v: &[&str]) -> Result<Args, String> {
        let v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
        parse_from(&v, 4, Path::new("data"))
    }

    #[test]
    fn prereg_tag_cannot_swallow_another_option() {
        assert!(p(&["run", "c.json", "--prereg-tag", "--smoke"]).is_err());
        assert!(p(&["run", "c.json", "--smoke", "--prereg-tag", "prereg-v1"]).is_err());
        assert!(p(&["run", "c.json", "--prereg-tag", ""]).is_err());
        assert!(p(&["run", "c.json", "--prereg-tag"]).is_err());
        assert!(p(&["run", "c.json", "--out", "--smoke"]).is_err());
        let a = p(&["run", "c.json", "--smoke", "--out", "o"]).unwrap();
        assert!(a.smoke && a.prereg.is_none());
        let a = p(&["run", "c.json", "--prereg-tag", "prereg-v1"]).unwrap();
        assert!(!a.smoke && a.prereg.as_deref() == Some("prereg-v1"));
    }

    #[test]
    fn tags_and_manifests() {
        assert!(valid_tag("prereg-v1") && valid_tag("prereg-v12"));
        assert!(
            !valid_tag("prereg-v")
                && !valid_tag("v1")
                && !valid_tag("--smoke")
                && !valid_tag("prereg-v1a")
        );
        let dir = std::env::temp_dir().join(format!("draft5v5-prereg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(
            check_prereg("prereg-v1", "00", &dir).is_err(),
            "no manifest"
        );
        let m = r#"{"tag":"prereg-v1","design_repo":"skimuic/runaway-paper","design_commit":"0123456789abcdef0123456789abcdef01234567","configs":{"main.json":"41221be9b174864a"}}"#;
        std::fs::write(dir.join("prereg-v1.json"), m).unwrap();
        assert!(check_prereg("prereg-v1", "41221BE9B174864A", &dir).is_ok());
        assert!(
            check_prereg("prereg-v1", "deadbeefdeadbeef", &dir).is_err(),
            "config not frozen"
        );
        assert!(check_prereg("prereg-v2", "41221be9b174864a", &dir).is_err());
        assert!(check_fresh_out(&dir).is_err());
        assert!(check_fresh_out(&dir.join("nope")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
