fn main() {
    // JBJ_RELEASE_EPOCH, the release time of this version, compiled into the app:
    // - floor for the licence clock (no date before this release is trusted);
    // - perpetual licences cover the versions released up to the end of their updates.
    // It is the time of the git commit being built, so building the same code again later
    // (a re-signed installer, a hotfix of an old version) keeps the same date and never
    // locks out perpetual customers. JBJ_RELEASE_EPOCH in the environment overrides it; without
    // git (a source archive) the build time is used. Never 0: an unknown date would cover
    // every perpetual licence.
    println!("cargo:rerun-if-env-changed=JBJ_RELEASE_EPOCH");
    let epoch = std::env::var("JBJ_RELEASE_EPOCH")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&e| e > 0)
        .or_else(commit_time)
        .unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(1));
    println!("cargo:rustc-env=JBJ_RELEASE_EPOCH={epoch}");
    tauri_build::build()
}

/// Commit time of HEAD (seconds), rebuilding when HEAD moves.
fn commit_time() -> Option<u64> {
    let git = std::path::Path::new("../.git");
    if git.is_dir() {
        println!("cargo:rerun-if-changed=../.git/HEAD");
        println!("cargo:rerun-if-changed=../.git/packed-refs");
        if let Some(r) = std::fs::read_to_string(git.join("HEAD")).ok().and_then(|h| h.strip_prefix("ref: ").map(|r| r.trim().to_string())) {
            println!("cargo:rerun-if-changed=../.git/{r}");
        }
    }
    let out = std::process::Command::new("git").args(["log", "-1", "--format=%ct"]).current_dir("..").output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()?.trim().parse::<u64>().ok().filter(|&e| e > 0)
}
