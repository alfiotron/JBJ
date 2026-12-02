//! Presence check (always on when the conformance check is off): every resampled image must be
//! in the output, in its place, readable and visible. Faults injected with
//! `job::run_with_fault` must stop the job with `presence` and leave no PDF; legitimate settings
//! (screen, K value, DeviceGray, another algorithm) must pass.

use jbj_lib::job::{run, run_with_fault, Fault, FaultAt, JobError, JobInput};
use jbj_lib::log::Log;
use jbj_lib::settings::{Printer, Settings};
use lopdf::{dictionary, Dictionary, Document, Object, Stream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("jbj-presence-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

/// 1-bit samples (1 = white): `ink(x, y)` true where the pixel is black.
fn bits(w: usize, h: usize, ink: impl Fn(usize, usize) -> bool) -> Vec<u8> {
    let row = w.div_ceil(8);
    let mut d = vec![0xFFu8; row * h];
    for y in 0..h {
        for x in 0..w {
            if ink(x, y) {
                d[y * row + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    d
}

/// Line art with shapes visible at 72 dpi: a solid disc, thick bars, a screen-tone band.
fn artwork(x: usize, y: usize) -> bool {
    let (dx, dy) = (x as f64 - 700.0, y as f64 - 500.0);
    let disc = dx * dx + dy * dy < 260.0 * 260.0;
    let bars = y > 1000 && (x / 90) % 2 == 0;
    let tone = x < 400 && y < 900 && (x % 8 < 3 && y % 8 < 3);
    disc || bars || tone
}

/// A screen tone only: uniform at 72 dpi.
fn tone(x: usize, y: usize) -> bool {
    x % 6 < 2 && y % 6 < 2
}

/// One page, one 1-bit 1200 dpi image (1200 × 1400 px = 72 × 84 pt), on a light tint or on paper.
fn sample(path: &PathBuf, ink: impl Fn(usize, usize) -> bool, tint: bool) {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let (w, h) = (1200usize, 1400usize);
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        bits(w, h, ink),
    ));
    let content = format!("{}q 72 0 0 84 40 50 cm /Im0 Do Q", if tint { "q 0.9 g 20 20 160 160 re f Q " } else { "" });
    let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(path).unwrap();
}

fn settings() -> Settings {
    Settings { printers: vec![Printer { name: "Indigo".into(), x: 812.8, y: 812.8 }], selected_printer: 0, ..Settings::default() }
}

fn job<'a>(input: &Path, output: &Path, s: &'a Settings) -> JobInput<'a> {
    JobInput { input: input.to_path_buf(), output: output.to_path_buf(), settings: s, copy_if_unchanged: false }
}

#[test]
fn faults_are_refused_without_the_conformance_check() {
    let input = tmp("art.pdf");
    sample(&input, artwork, true);
    let s = settings();
    assert!(!s.conformance_check, "the presence check runs when the conformance check is off");
    let faults = [
        Fault::DropDraw,
        Fault::CoverDraw,
        Fault::BlankPixels,
        Fault::InvertPixels,
        Fault::FlipPixels,
        Fault::CoverPatch(0.5),
        Fault::ShiftDraw(30.0, 0.0),
    ];
    for f in faults {
        let output = tmp(&format!("art_{f:?}.pdf").replace(['(', ')', ',', ' ', '.'], "_"));
        let r = run_with_fault(job(&input, &output, &s), FaultAt { page: 1, fault: f }, &AtomicBool::new(false), &Log::open(None, false), &|_| {});
        match r {
            Err(JobError::Failed(code, detail)) => assert_eq!(code, "presence", "{f:?}: {detail}"),
            other => panic!("{f:?} not refused: {other:?}"),
        }
        assert!(!output.exists(), "{f:?}: no PDF may be written");
    }
}

/// A screen tone on paper is uniform at 72 dpi: its overall ink is what is checked. (On a
/// tint as dark as the tone itself nothing can be told apart at 72 dpi; a draw that is missing
/// altogether is still refused by the structural audit of the saved file.)
#[test]
fn flat_screen_tone_missing_or_blank_is_refused() {
    let input = tmp("tone.pdf");
    sample(&input, tone, false);
    let s = settings();
    for f in [Fault::DropDraw, Fault::BlankPixels, Fault::CoverDraw] {
        let output = tmp(&format!("tone_{f:?}.pdf"));
        let r = run_with_fault(job(&input, &output, &s), FaultAt { page: 1, fault: f }, &AtomicBool::new(false), &Log::open(None, false), &|_| {});
        assert!(matches!(&r, Err(JobError::Failed(code, _)) if *code == "presence"), "{f:?}: {r:?}");
        assert!(!output.exists());
    }
    let output = tmp("tone_ok.pdf");
    let sum = run(job(&input, &output, &s), &AtomicBool::new(false), &Log::open(None, false), &|_| {}).expect("legitimate run");
    assert_eq!(sum.presence_pages, 1);
}

#[test]
fn legitimate_settings_pass() {
    let input = tmp("art_ok.pdf");
    sample(&input, artwork, true);
    let base = settings();
    let variants: Vec<(&str, Settings)> = vec![
        ("default", base.clone()),
        ("mitchell", Settings { algorithm: "mitchell".into(), ..base.clone() }),
        ("1625.6 dpi", Settings { printers: vec![Printer { name: "HD".into(), x: 1625.6, y: 1625.6 }], ..base.clone() }),
        ("holes 50 % + K 10 % + DeviceGray", Settings { lighten_solid_blacks: true, black_coverage: 0.5, rewrite_black: true, mask_black_level: 0.1, device_gray: true, ..base.clone() }),
        ("K 99 %", Settings { rewrite_black: true, mask_black_level: 0.99, ..base.clone() }),
    ];
    for (label, s) in variants {
        let output = tmp(&format!("art_ok_{}.pdf", label.replace([' ', '%', '+', '.'], "_")));
        let sum = run(job(&input, &output, &s), &AtomicBool::new(false), &Log::open(None, false), &|_| {}).unwrap_or_else(|e| panic!("{label}: {e:?}"));
        assert_eq!(sum.presence_pages, 1, "{label}");
        assert_eq!(sum.verified_pages, 0, "{label}");
        assert!(output.exists(), "{label}");
    }
}

/// With the conformance check on, the presence check does not run (the conformance check
/// covers it and more).
#[test]
fn conformance_check_replaces_the_presence_check() {
    let input = tmp("art_conf.pdf");
    sample(&input, artwork, true);
    let s = Settings { conformance_check: true, ..settings() };
    let output = tmp("art_conf_out.pdf");
    let sum = run(job(&input, &output, &s), &AtomicBool::new(false), &Log::open(None, false), &|_| {}).expect("legitimate run");
    assert_eq!(sum.presence_pages, 0);
    assert_eq!(sum.verified_pages, 1);
}


// ── cases raised by the council (2026-11-30) ──

/// One draw on a page: 1-bit samples at 1200 dpi, placed by `ctm`, after `pre` (fill colour).
struct Draw {
    w: usize,
    h: usize,
    ink: Box<dyn Fn(usize, usize) -> bool>,
    stencil: bool,
    pre: &'static str,
    ctm: [f64; 6],
}

/// A 200 × 200 pt page: `background` operators, then the draws in order.
fn page_with(path: &PathBuf, background: &str, draws: Vec<Draw>) {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let mut xo = Dictionary::new();
    let mut content = background.to_string();
    for (k, d) in draws.iter().enumerate() {
        let mut dict = dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => d.w as i64, "Height" => d.h as i64 };
        if d.stencil {
            dict.set("ImageMask", true);
        } else {
            dict.set("BitsPerComponent", 1);
            dict.set("ColorSpace", "DeviceGray");
        }
        let id = doc.add_object(Stream::new(dict, bits(d.w, d.h, &d.ink)));
        let name = format!("Im{k}");
        xo.set(name.as_bytes(), id);
        let [a, b, c, dd, e, f] = d.ctm;
        content.push_str(&format!(" q {} {a} {b} {c} {dd} {e} {f} cm /{name} Do Q", d.pre));
    }
    let c = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        "Resources" => dictionary! { "XObject" => xo },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(path).unwrap();
}

fn refused(label: &str, input: &Path, s: &Settings, f: Fault) {
    let output = tmp(&format!("{label}_{f:?}.pdf").replace(['(', ')', ',', ' ', '.', '%', '+'], "_"));
    let r = run_with_fault(job(input, &output, s), FaultAt { page: 1, fault: f }, &AtomicBool::new(false), &Log::open(None, false), &|_| {});
    match r {
        Err(JobError::Failed(code, detail)) => assert_eq!(code, "presence", "{label} {f:?}: {detail}"),
        other => panic!("{label} {f:?} not refused: {other:?}"),
    }
    assert!(!output.exists(), "{label} {f:?}: no PDF may be written");
}

fn passes(label: &str, input: &Path, s: &Settings) {
    let output = tmp(&format!("{label}_ok.pdf").replace([' ', '.', '%', '+'], "_"));
    let sum = run(job(input, &output, s), &AtomicBool::new(false), &Log::open(None, false), &|_| {}).unwrap_or_else(|e| panic!("{label}: {e:?}"));
    assert!(sum.presence_pages >= 1, "{label}: {sum:?}");
}

/// A white mask over a black area (a balloon): uniform, it lightens what is under it. Turned
/// transparent with the draw still in place, it must be seen.
#[test]
fn white_mask_over_black_that_vanishes_is_refused() {
    let input = tmp("white_mask.pdf");
    page_with(&input, "q 0 g 20 20 160 160 re f Q", vec![Draw { w: 1200, h: 1200, ink: Box::new(|_, _| true), stencil: true, pre: "1 g", ctm: [72.0, 0.0, 0.0, 72.0, 60.0, 60.0] }]);
    refused("white_mask", &input, &settings(), Fault::BlankPixels);
    passes("white_mask", &input, &settings());
}

/// An opaque black bitmap over a grey tint, legitimately taken to K 10 %: its black may end up
/// lighter than the tint, which is not a missing image.
#[test]
fn opaque_bitmap_over_tint_at_k10_passes() {
    let input = tmp("tint_k10.pdf");
    page_with(&input, "q 0 0 0 0.3 k 20 20 160 160 re f Q", vec![Draw { w: 1200, h: 1400, ink: Box::new(artwork), stencil: false, pre: "", ctm: [72.0, 0.0, 0.0, 84.0, 40.0, 50.0] }]);
    passes("tint_k10", &input, &Settings { rewrite_black: true, mask_black_level: 0.1, ..settings() });
    passes("tint_k10_dg", &input, &Settings { rewrite_black: true, mask_black_level: 0.1, device_gray: true, ..settings() });
}

/// Thin line art (2–3 px lines at 1200 dpi): no area is solid, so losing half of it must be
/// seen by the zones.
#[test]
fn thin_line_art_losing_an_area_is_refused() {
    let lines = |x: usize, y: usize| x % 40 < 3 || y % 52 < 2 || (x + y) % 70 < 2;
    let input = tmp("lines.pdf");
    page_with(&input, "", vec![Draw { w: 1200, h: 1400, ink: Box::new(lines), stencil: false, pre: "", ctm: [72.0, 0.0, 0.0, 84.0, 40.0, 50.0] }]);
    refused("lines", &input, &settings(), Fault::CoverPatch(0.5));
    refused("lines", &input, &settings(), Fault::BlankHalf);
    passes("lines", &input, &settings());
    passes("lines_mitchell", &input, &Settings { algorithm: "mitchell".into(), ..settings() });
    // sparse: lines far apart, a shape at 72 dpi, few inked cells
    let sparse = |x: usize, y: usize| x % 220 < 3 || y % 260 < 2 || (x + 2 * y) % 330 < 3;
    let input = tmp("lines_sparse.pdf");
    page_with(&input, "", vec![Draw { w: 1200, h: 1400, ink: Box::new(sparse), stencil: false, pre: "", ctm: [72.0, 0.0, 0.0, 84.0, 40.0, 50.0] }]);
    refused("lines_sparse", &input, &settings(), Fault::CoverPatch(0.5));
    refused("lines_sparse", &input, &settings(), Fault::BlankHalf);
    passes("lines_sparse", &input, &settings());
    passes("lines_sparse_k", &input, &Settings { lighten_solid_blacks: true, black_coverage: 0.5, rewrite_black: true, mask_black_level: 0.1, device_gray: true, ..settings() });
}

/// A page almost all black: the inked cells are nearly all of them.
#[test]
fn mostly_black_image_with_a_patch_is_refused() {
    let dark = |x: usize, y: usize| !(x % 150 < 6 || y % 170 < 6);
    let input = tmp("dark.pdf");
    page_with(&input, "", vec![Draw { w: 1200, h: 1400, ink: Box::new(dark), stencil: false, pre: "", ctm: [72.0, 0.0, 0.0, 84.0, 40.0, 50.0] }]);
    refused("dark", &input, &settings(), Fault::CoverPatch(0.5));
    refused("dark", &input, &settings(), Fault::BlankHalf);
    passes("dark", &input, &settings());
    passes("dark_holes", &input, &Settings { lighten_solid_blacks: true, black_coverage: 0.5, ..settings() });
}

/// An image that shows nothing (white, opaque, on paper) and comes out printed: the renders
/// cannot tell it from an original the rasterizer could not draw, so the page is reported as
/// not verifiable (orange in the summary) instead of stopping the book.
#[test]
fn blank_image_that_prints_is_reported_unverified() {
    let input = tmp("blank.pdf");
    page_with(&input, "", vec![Draw { w: 1200, h: 1200, ink: Box::new(|_, _| false), stencil: false, pre: "", ctm: [72.0, 0.0, 0.0, 72.0, 60.0, 60.0] }]);
    let output = tmp("blank_inverted.pdf");
    let sum = run_with_fault(job(&input, &output, &settings()), FaultAt { page: 1, fault: Fault::InvertPixels }, &AtomicBool::new(false), &Log::open(None, false), &|_| {}).expect("reported, not refused");
    assert_eq!(sum.presence_unverified_pages, vec![1]);
    let output = tmp("blank_ok.pdf");
    let sum = run(job(&input, &output, &settings()), &AtomicBool::new(false), &Log::open(None, false), &|_| {}).expect("legitimate run");
    assert!(sum.presence_unverified_pages.is_empty());
}

/// Two resampled bitmaps overlapping: a thin black stencil over a coarse texture. The stencil
/// vanishing (draw still there) must be seen, although the texture fills its box and dominates
/// what the two print together.
#[test]
fn overlapping_draw_that_vanishes_is_refused() {
    let input = tmp("overlap.pdf");
    let texture = |x: usize, y: usize| (x / 60 + y / 60) % 2 == 0;
    // a thin ring and cross: little ink next to the texture filling its box
    let sigil = |x: usize, y: usize| {
        let (dx, dy) = (x as f64 - 150.0, y as f64 - 150.0);
        let r = (dx * dx + dy * dy).sqrt();
        (r > 120.0 && r < 132.0) || dx.abs() < 6.0 || dy.abs() < 6.0
    };
    page_with(
        &input,
        "",
        vec![
            Draw { w: 1800, h: 1800, ink: Box::new(texture), stencil: false, pre: "", ctm: [108.0, 0.0, 0.0, 108.0, 40.0, 40.0] },
            Draw { w: 300, h: 300, ink: Box::new(sigil), stencil: true, pre: "0 g", ctm: [18.0, 0.0, 0.0, 18.0, 85.0, 85.0] },
        ],
    );
    refused("overlap", &input, &settings(), Fault::BlankSmallest);
    passes("overlap", &input, &settings());
}
