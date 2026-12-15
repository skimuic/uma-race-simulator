// Embeds the source commit and dirty state at build time, so provenance names the code the binary was built from
// (draft5v5, A5-12), not whatever the checkout holds when it runs.
use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let o = Command::new("git").args(args).output().ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn main() {
    let commit = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty = git(&[
        "status",
        "--porcelain",
        "--",
        "src",
        "Cargo.toml",
        "Cargo.lock",
        "build.rs",
    ])
    .map_or("unknown".into(), |s| (!s.is_empty()).to_string());
    println!("cargo:rustc-env=UMA_BUILD_COMMIT={commit}");
    println!("cargo:rustc-env=UMA_BUILD_DIRTY={dirty}");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
    println!("cargo:rerun-if-changed=src");
}
