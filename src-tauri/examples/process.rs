//! Runs the whole job from the terminal (same code as the app's Start button):
//!
//!   cargo run --release --manifest-path src-tauri/Cargo.toml --example process -- in.pdf out.pdf [dpi] [--debug] [--gray] [--keep-strips] [--algo=copydot|mitchell|…] [--dither=bluenoise|decorr3] [--conform] [--devicegray] [--holes] [--coverage=0.85] [--k=0.85] [--lift=0.2] [--log=DIR]

use jbj_lib::job::{run, JobInput};
use jbj_lib::log::Log;
use jbj_lib::settings::{Printer, Settings};
use std::sync::atomic::AtomicBool;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let files: Vec<&String> = args.iter().filter(|a| !a.starts_with("--") && a.parse::<f64>().is_err()).collect();
    if files.len() < 2 {
        eprintln!("usage: process <in.pdf> <out.pdf> [dpi] [--debug] [--gray] [--keep-strips] [--algo=NAME] [--dither=NAME] [--conform] [--devicegray] [--holes] [--coverage=V] [--k=V] [--lift=V] [--log=DIR]");
        std::process::exit(2);
    }
    let dpi = args.iter().find_map(|a| a.parse::<f64>().ok()).unwrap_or(812.8);
    let s = Settings {
        printers: vec![Printer { name: format!("{dpi} dpi"), x: dpi, y: dpi }],
        selected_printer: 0,
        debug: args.iter().any(|a| a == "--debug"),
        grayscale: args.iter().any(|a| a == "--gray"),
        enable_remove_strips: !args.iter().any(|a| a == "--keep-strips"),
        conformance_check: args.iter().any(|a| a == "--conform"),
        device_gray: args.iter().any(|a| a == "--devicegray"),
        ..Settings::default()
    };
    let mut s = s;
    if let Some(a) = args.iter().find_map(|a| a.strip_prefix("--algo=")) {
        s.algorithm = a.to_string();
    }
    if let Some(d) = args.iter().find_map(|a| a.strip_prefix("--dither=")) {
        s.dither_mode = d.to_string();
    }
    // black settings: blue-noise holes, K value, black lift
    s.lighten_solid_blacks = args.iter().any(|a| a == "--holes");
    if let Some(c) = args.iter().find_map(|a| a.strip_prefix("--coverage=")).and_then(|v| v.parse::<f64>().ok()) {
        s.black_coverage = c;
    }
    if let Some(k) = args.iter().find_map(|a| a.strip_prefix("--k=")).and_then(|v| v.parse::<f32>().ok()) {
        s.rewrite_black = true;
        s.mask_black_level = k;
    }
    if let Some(l) = args.iter().find_map(|a| a.strip_prefix("--lift=")).and_then(|v| v.parse().ok()) {
        s.black_lift = l;
    }
    let log_dir = args.iter().find_map(|a| a.strip_prefix("--log=")).map(std::path::PathBuf::from);
    let log = Log::open(log_dir.as_deref(), s.debug);
    let cancel = AtomicBool::new(false);
    let r = run(JobInput { input: files[0].into(), output: files[1].into(), settings: &s, copy_if_unchanged: false }, &cancel, &log, &|p| {
        eprint!("\r{:<9} {:>4}/{:<4} {:5.1}%   ", p.phase, p.done, p.total, p.percent);
    });
    eprintln!();
    match r {
        Ok(sum) => println!("{}", serde_json::to_string_pretty(&sum).unwrap()),
        Err(e) => {
            eprintln!("FAILED: {e}");
            std::process::exit(1);
        }
    }
}
