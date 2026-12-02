fn main() {
    // floor for the licence clock: no date before this build is trusted
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    println!("cargo:rustc-env=JBJ_BUILD_EPOCH={now}");
    tauri_build::build()
}
