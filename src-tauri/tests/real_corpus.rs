//! Labelled corpus on real books (ignored by default: the PDFs are not in the repository).
//!
//!   JBJ_CORPUS=<folder of PDFs> cargo test --release --manifest-path src-tauri/Cargo.toml --test real_corpus -- --ignored --nocapture
//!
//! Default folder: `.legato/lab/pdf-reali` of the project. From every book a few significant
//! pages are cut out (largest resampled bitmap, largest stencil, a page with a removal) and
//! run through the whole job with the conformance check on:
//!
//! - **must pass**: legitimate settings (printers, black settings, algorithms);
//! - **must fail**: faults that would show in print, injected with `job::run_with_fault`;
//! - **measured**: small faults, to see where the checks stop seeing (reported, not asserted).
//!
//! The report (one line per run, with the lowest correlation measured) is printed and written to
//! `target/real_corpus_report.tsv`; the test fails on any "must" not met.

use jbj_lib::job::{run, run_with_fault, Fault, FaultAt, JobInput};
use jbj_lib::log::Log;
use jbj_lib::pdf::scan::{load, scan, Action, ScanOptions};
use jbj_lib::settings::{Printer, Settings};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn corpus_dir() -> PathBuf {
    std::env::var_os("JBJ_CORPUS").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../.legato/lab/pdf-reali"))
}

fn work_dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("jbj-corpus-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn settings(dpi: f64) -> Settings {
    Settings {
        printers: vec![Printer { name: format!("{dpi} dpi"), x: dpi, y: dpi }],
        selected_printer: 0,
        conformance_check: true,
        ..Settings::default()
    }
}

/// One page cut out of a book.
struct Sample {
    label: String,
    pdf: PathBuf,
    /// The page has a resampled bitmap at 1200 dpi (faults can be injected).
    faultable: bool,
}

/// Cuts the significant pages of every book into one-page PDFs.
fn samples(dir: &Path) -> Vec<Sample> {
    let mut books: Vec<PathBuf> = std::fs::read_dir(corpus_dir())
        .expect("corpus folder (set JBJ_CORPUS)")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pdf")))
        .collect();
    books.sort();
    let opts = ScanOptions { res_x: 1200.0, res_y: 1200.0, enable_resize: true, remove_outside_trim: true, grayscale: false, lighten_solid_blacks: false, rewrite_black: false, device_gray: false, jbig2: false };
    let mut out = Vec::new();
    for book in books {
        let name: String = book.file_stem().unwrap().to_string_lossy().chars().filter(|c| c.is_alphanumeric()).take(24).collect();
        let doc = load(&book).expect("book loads");
        let r = scan(&doc, &opts, |_, _| {}).expect("book scans");
        let ok = |i: &&jbj_lib::pdf::scan::PlacedImage| !i.page_untouched && i.unsupported.is_none();
        let area = |i: &jbj_lib::pdf::scan::PlacedImage| u64::from(i.resize_w) * u64::from(i.resize_h);
        let mut picks: Vec<(u32, bool, &str)> = Vec::new();
        if let Some(i) = r.images.iter().filter(ok).filter(|i| i.action == Action::Resize && i.bitmap && !i.is_stencil).max_by_key(|i| area(i)) {
            picks.push((i.page, true, "bitmap"));
        }
        if let Some(i) = r.images.iter().filter(ok).filter(|i| i.action == Action::Resize && i.is_stencil).max_by_key(|i| area(i)) {
            picks.push((i.page, true, "stencil"));
        }
        if let Some(i) = r.images.iter().filter(ok).find(|i| i.action == Action::Remove) {
            let resampled = r.images.iter().any(|j| j.page == i.page && j.action == Action::Resize && ok(&j));
            picks.push((i.page, resampled, "removal"));
        }
        // pages that once gave a false alarm (fine screens aliasing in the 144 dpi render)
        let stem = book.file_stem().unwrap().to_string_lossy().to_string();
        for (prefix, page, kind) in REGRESSION_PAGES {
            if stem.starts_with(prefix) && !picks.iter().any(|p| p.0 == *page) {
                picks.push((*page, true, kind));
            }
        }
        picks.dedup_by_key(|p| p.0);
        let total = doc.get_pages().len() as u32;
        for (page, faultable, kind) in picks {
            let pdf = dir.join(format!("{name}_p{page}.pdf"));
            let mut one = doc.clone();
            let drop: Vec<u32> = (1..=total).filter(|p| *p != page).collect();
            one.delete_pages(&drop);
            one.prune_objects();
            one.save(&pdf).expect("save sample page");
            out.push(Sample { label: format!("{name} p.{page} ({kind})"), pdf, faultable });
        }
    }
    out
}

/// Pages of the corpus that once failed a legitimate run: (book file name prefix, page, label).
const REGRESSION_PAGES: &[(&str, u32, &str)] = &[("1322_350851", 26, "fine screen"), ("HunterXHunter", 59, "fine screen")];

/// Mean and peak intensity of the largest local patch reported by check 2B.
fn patch_strength_in(text: &str, marker: &str) -> Option<(f64, f64)> {
    let line = text.lines().rev().find(|l| l.contains(marker))?;
    let num = |key: &str| -> Option<f64> {
        let rest = &line[line.rfind(key)? + key.len()..];
        rest.split(|c: char| !(c.is_ascii_digit() || c == '.')).next()?.parse().ok()
    };
    Some((num("mean ")?, num("peak ")?))
}

/// Lowest correlation of check 2B: from the log on success, from the failure detail otherwise.
fn ncc_in(text: &str, marker: &str) -> Option<f64> {
    let line = text.lines().rev().find(|l| l.contains(marker))?;
    let rest = &line[line.find("NCC ")? + 4..];
    rest.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).next()?.parse().ok()
}

/// Largest local patch (mm²) reported by check 2B in a line containing `marker`.
fn patch_in(text: &str, marker: &str) -> Option<f64> {
    let line = text.lines().rev().find(|l| l.contains(marker))?;
    let rest = &line[line.rfind(" cells (")? + 8..];
    rest.split(|c: char| !(c.is_ascii_digit() || c == '.')).next()?.parse().ok()
}

enum Expect {
    Pass,
    Fail,
    Measure,
}

struct Outcome {
    sample: String,
    case: String,
    expect: Expect,
    result: String,
    ncc: Option<f64>,
    patch: Option<f64>,
    strength: Option<(f64, f64)>,
    seconds: f64,
}

fn run_case(dir: &Path, n: usize, sample: &Sample, case: &str, s: &Settings, fault: Option<Fault>, expect: Expect) -> Outcome {
    let out = dir.join(format!("out_{n}.pdf"));
    let log_dir = dir.join(format!("log_{n}"));
    let log = Log::open(Some(&log_dir), false);
    let job = JobInput { input: sample.pdf.clone(), output: out.clone(), settings: s, copy_if_unchanged: false };
    let t = std::time::Instant::now();
    let r = match fault {
        Some(f) => run_with_fault(job, FaultAt { page: 1, fault: f }, &AtomicBool::new(false), &log, &|_| {}),
        None => run(job, &AtomicBool::new(false), &log, &|_| {}),
    };
    let seconds = t.elapsed().as_secs_f64();
    let text = std::fs::read_to_string(log_dir.join("jbj.log")).unwrap_or_default();
    let _ = std::fs::remove_file(&out);
    let (result, ncc, patch, strength) = match &r {
        Ok(_) => ("OK".to_string(), ncc_in(&text, "lowest correlation"), patch_in(&text, "largest patch"), patch_strength_in(&text, "largest patch")),
        Err(jbj_lib::job::JobError::Failed(code, detail)) => (format!("{code}: {}", detail.chars().take(110).collect::<String>()), ncc_in(detail, "NCC "), patch_in(detail, "patch "), patch_strength_in(detail, "patch ")),
        Err(e) => (format!("{e:?}"), None, None, None),
    };
    Outcome { sample: sample.label.clone(), case: case.to_string(), expect, result, ncc, patch, strength, seconds }
}

#[test]
#[ignore = "needs the real books (JBJ_CORPUS)"]
fn real_corpus_labelled() {
    let dir = work_dir();
    let samples = samples(&dir);
    assert!(!samples.is_empty(), "no PDF in {}", corpus_dir().display());

    let pass: Vec<(&str, Settings)> = vec![
        ("1200", settings(1200.0)),
        ("812.8", settings(812.8)),
        ("1625.6 mitchell", Settings { algorithm: "mitchell".into(), ..settings(1625.6) }),
        ("holes+K85+DG", Settings { lighten_solid_blacks: true, rewrite_black: true, mask_black_level: 0.85, device_gray: true, ..settings(1200.0) }),
        ("holes 50%", Settings { lighten_solid_blacks: true, black_coverage: 0.5, ..settings(1200.0) }),
    ];
    let must_fail: Vec<(&str, Fault)> = vec![
        ("invert", Fault::InvertPixels),
        ("upside down", Fault::FlipPixels),
        ("blank", Fault::BlankPixels),
        ("content +24 px (0.5 mm)", Fault::ShiftPixels(24)),
        ("patch 30 %", Fault::CoverPatch(0.30)),
        ("patch 10 %", Fault::CoverPatch(0.10)),
        ("draw +0.3 pt", Fault::ShiftDraw(0.3, 0.0)),
        ("draw +1 pt", Fault::ShiftDraw(1.0, 1.0)),
        ("draw +3 pt", Fault::ShiftDraw(0.0, 3.0)),
        ("draw dropped", Fault::DropDraw),
    ];
    let measured: Vec<(&str, Fault)> = vec![
        ("content +4 px", Fault::ShiftPixels(4)),
        ("patch 3 %", Fault::CoverPatch(0.03)),
        ("draw +0.15 pt", Fault::ShiftDraw(0.15, 0.0)),
    ];

    let mut outcomes = Vec::new();
    let mut n = 0;
    for sm in &samples {
        for (case, s) in &pass {
            n += 1;
            let o = run_case(&dir, n, sm, case, s, None, Expect::Pass);
            eprintln!("{:40} {:24} {}", o.sample, o.case, o.result);
            outcomes.push(o);
        }
        if !sm.faultable {
            continue;
        }
        for (case, f) in &must_fail {
            n += 1;
            let o = run_case(&dir, n, sm, case, &settings(1200.0), Some(*f), Expect::Fail);
            eprintln!("{:40} {:24} {}", o.sample, o.case, o.result);
            outcomes.push(o);
        }
        for (case, f) in &measured {
            n += 1;
            let o = run_case(&dir, n, sm, case, &settings(1200.0), Some(*f), Expect::Measure);
            eprintln!("{:40} {:24} {}", o.sample, o.case, o.result);
            outcomes.push(o);
        }
    }

    // misses understood and accepted: (sample, case, why)
    let known_limits: &[(&str, &str, &str)] = &[
        ("Lisoladellalussuria", "patch 10 %", "image drawn at 15 % opacity: every change stays under the cell tolerance"),
        ("Lisoladellalussuria", "content +24 px (0.5 mm)", "image drawn at 15 % opacity: every change stays under the cell tolerance"),
    ];
    let known = |o: &Outcome| known_limits.iter().find(|(sm, case, _)| o.sample.contains(sm) && o.case == *case).map(|k| k.2);
    let mut report = String::from("sample\tcase\texpect\tresult\tncc\tpatch_mm2\tpatch_mean\tpatch_peak\tseconds\n");
    let mut violations = Vec::new();
    for o in &outcomes {
        let (exp, bad) = match o.expect {
            Expect::Pass => ("pass", o.result != "OK"),
            Expect::Fail => ("fail", o.result == "OK"),
            Expect::Measure => ("measure", false),
        };
        let why = if bad { known(o) } else { None };
        if let Some(why) = why {
            eprintln!("known limit: {} / {}: {why}", o.sample, o.case);
        } else if bad {
            violations.push(format!("{} / {}: expected {exp}, got {}", o.sample, o.case, o.result));
        }
        report.push_str(&format!(
            "{}\t{}\t{exp}\t{}\t{}\t{}\t{}\t{}\t{:.1}\n",
            o.sample,
            o.case,
            o.result,
            o.ncc.map_or("—".into(), |v| format!("{v:.3}")),
            o.patch.map_or("—".into(), |v| format!("{v:.1}")),
            o.strength.map_or("—".into(), |v| format!("{:.3}", v.0)),
            o.strength.map_or("—".into(), |v| format!("{:.3}", v.1)),
            o.seconds
        ));
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/real_corpus_report.tsv");
    std::fs::write(&path, &report).expect("write report");
    // summary of the margins the thresholds work in
    let min_pass = outcomes.iter().filter(|o| matches!(o.expect, Expect::Pass) && o.result == "OK").filter_map(|o| o.ncc).fold(f64::INFINITY, f64::min);
    let max_fail = outcomes.iter().filter(|o| !matches!(o.expect, Expect::Pass) && o.result != "OK").filter_map(|o| o.ncc).fold(f64::NEG_INFINITY, f64::max);
    eprintln!("\n{report}\nlowest correlation of a legitimate run: {min_pass:.3}; highest correlation of a refused fault: {max_fail:.3}");
    eprintln!("report: {}", path.display());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(violations.is_empty(), "{} violation(s):\n{}", violations.len(), violations.join("\n"));
}
