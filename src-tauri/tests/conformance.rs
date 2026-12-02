//! Prepress conformance suite (setting `conformanceCheck`).
//!
//! 1. End to end: `job::run` on generated manga pages (line art, bleed strip, balloon and
//!    Helvetica dialogue over the bitmap, clipping path) must pass the check.
//! 2. Fault injection on `verify_modified_pages`: overlay faults (check 1) and image faults
//!    (check 2) must be refused with the right kind on the right page.
//! 3. Diagnostics: debug renders, debug TIFFs, and no PDF left behind by a refused job.

// `ConformanceError::Failed` carries the debug renders by value (as allowed in `conform.rs`)
#![allow(clippy::result_large_err)]

use jbj_lib::imaging::tiff;
use jbj_lib::job::{run, JobError, JobInput, Summary};
use jbj_lib::log::Log;
use jbj_lib::pdf::conform::{self, ConformanceError, ConformanceFailure, ConformanceFailureKind, ConformancePlan, ReplacedImageCheck};
use jbj_lib::settings::{Printer, Settings};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

// ───────────────────────────── temporary folders ─────────────────────────────

/// A unique folder under the system temp dir, removed when dropped (also on a failed test).
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("jbj-conformance-{}-{n}-{label}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temporary folder");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn file_names(&self) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(&self.0).expect("read temporary folder").map(|e| e.expect("entry").file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ───────────────────────────── artwork ─────────────────────────────

/// True = black. A non-symmetric "manga panel": frame, irregular solid blocks (large enough
/// for the blue-noise holes) and a light screentone everywhere else, so that no 5×5 px window
/// of a 144 dpi render inside the panel is pure paper white. A mirrored or inverted copy is
/// therefore judged by the image check, not by the "darkened white paper" overlay rule.
fn manga_black(x: usize, y: usize, side: usize) -> bool {
    if x < 8 || y < 8 || x >= side - 8 || y >= side - 8 {
        return true;
    }
    let cell = side / 12;
    let (gx, gy) = ((x / cell) as u32, (y / cell) as u32);
    let mut h = gx.wrapping_mul(0x9E37_79B1) ^ gy.wrapping_mul(0x85EB_CA77) ^ 0x1234_5678;
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 13;
    if h % 5 < 2 {
        return true;
    }
    x % 10 < 2 && y % 10 < 2
}

/// Packed 1-bit rows; `black_bit` is the sample value that means black.
fn pack(side: usize, black_bit: u8, black: impl Fn(usize, usize) -> bool) -> Vec<u8> {
    let row = side.div_ceil(8);
    let mut data = vec![0u8; row * side];
    for y in 0..side {
        for x in 0..side {
            let bit = if black(x, y) { black_bit } else { 1 - black_bit };
            if bit == 1 {
                data[y * row + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    data
}

fn gray_image_1bit(side: usize, data: Vec<u8>) -> Stream {
    Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64,
            "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray", "Decode" => vec![0.into(), 1.into()],
        },
        data,
    )
}

fn helvetica(doc: &mut Document) -> ObjectId {
    doc.add_object(dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica", "Encoding" => "WinAnsiEncoding" })
}

fn add_page(doc: &mut Document, pages: ObjectId, content: &str, xobjects: Dictionary, font: ObjectId) -> ObjectId {
    let contents = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
    doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => contents,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "TrimBox" => vec![10.into(), 10.into(), 290.into(), 290.into()],
        "Resources" => dictionary! { "XObject" => xobjects, "Font" => dictionary! { "F1" => font } },
    })
}

fn finish_document(doc: &mut Document, pages: ObjectId, kids: &[ObjectId]) {
    let kids_objects: Vec<Object> = kids.iter().map(|&k| k.into()).collect();
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids_objects, "Count" => kids.len() as i64 }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
}

// ───────────────────────────── 1. end to end ─────────────────────────────

/// 960 px on 115.2 pt = 600 dpi.
const SIDE: usize = 960;
const SIDE_PT: f64 = 115.2;

/// Opaque white balloon with a black border, and its Helvetica dialogue, over the artwork.
const E2E_BALLOON: &str = "q 1 g 90 85 100 45 re f 0 G 2 w 90 85 100 45 re S Q BT /F1 12 Tf 0 g 120 103 Td (Ciao!) Tj ET";

/// Page 1: 600 dpi line art inside a clipping path, bleed strip outside the TrimBox, a stencil
/// painted in 100 K, balloon and dialogue on top. Page 2: the line art turned by 90°.
/// With `with_gray`, page 1 also has an 8-bit DeviceGray image that is really line art.
fn write_manga_sample(path: &Path, with_gray: bool) {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let font = helvetica(&mut doc);
    let art = doc.add_object(gray_image_1bit(SIDE, pack(SIDE, 0, |x, y| manga_black(x, y, SIDE))));
    // another object for page 2, so each page has its own draw and its own new image
    let art_turned = doc.add_object(gray_image_1bit(SIDE, pack(SIDE, 0, |x, y| manga_black(y, x, SIDE))));
    // stencil: sample 0 paints
    let mask_side = 480usize;
    let stencil = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => mask_side as i64, "Height" => mask_side as i64, "ImageMask" => true },
        pack(mask_side, 0, |x, y| manga_black(x, y, mask_side)),
    ));
    let strip = doc.add_object(gray_image_1bit(400, pack(400, 0, |x, y| (x / 20 + y / 20) % 2 == 0)));

    let mut content = format!(
        "q 55 55 130 130 re W n q {SIDE_PT} 0 0 {SIDE_PT} 60 60 cm /Im0 Do Q Q \
         q 0 0 0 1 k 57.6 0 0 57.6 210 210 cm /Mk Do Q \
         q 8 0 0 200 0 40 cm /St Do Q \
         {E2E_BALLOON} \
         BT /F1 14 Tf 0 g 30 250 Td (Capitolo 1) Tj ET"
    );
    let mut xobjects = dictionary! { "Im0" => art, "Mk" => stencil, "St" => strip };
    if with_gray {
        let gray_side = 600usize; // 72 pt = 600 dpi
        let pixels: Vec<u8> = (0..gray_side * gray_side)
            .map(|i| {
                let (x, y) = (i % gray_side, i / gray_side);
                if manga_black(x, y, gray_side) {
                    0
                } else if x > gray_side / 2 && y > gray_side / 2 {
                    180
                } else {
                    255
                }
            })
            .collect();
        let gray = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => gray_side as i64, "Height" => gray_side as i64,
                "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray",
            },
            pixels,
        ));
        xobjects.set("Gr", gray);
        content.push_str(" q 72 0 0 72 200 30 cm /Gr Do Q");
    }
    let page1 = add_page(&mut doc, pages, &content, xobjects, font);

    let turned = format!("q 0 {SIDE_PT} -{SIDE_PT} 0 200 60 cm /Im1 Do Q {E2E_BALLOON}");
    let page2 = add_page(&mut doc, pages, &turned, dictionary! { "Im1" => art_turned }, font);

    finish_document(&mut doc, pages, &[page1, page2]);
    doc.save(path).expect("save sample");
}

fn e2e_settings(x: f64, y: f64) -> Settings {
    Settings {
        printers: vec![Printer { name: "Test".into(), x, y }],
        selected_printer: 0,
        enable_resize: true,
        enable_remove_strips: true,
        conformance_check: true,
        ..Settings::default()
    }
}

/// Runs the job on the manga sample; checks the output loads, the input is untouched and
/// the "verify" phase appears exactly when the check is on.
fn run_manga(label: &str, settings: &Settings, with_gray: bool) -> (Summary, Document, TempDir) {
    let dir = TempDir::new(label);
    let (input, output) = (dir.path("tavole.pdf"), dir.path("Processed_tavole.pdf"));
    write_manga_sample(&input, with_gray);
    let before = std::fs::read(&input).expect("read input");
    let phases: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|p| {
        phases.lock().unwrap().push(p.phase);
    })
    .unwrap_or_else(|e| panic!("{label}: job failed: {e}"));
    assert_eq!(std::fs::read(&input).expect("read input"), before, "{label}: input touched");
    assert!(output.is_file(), "{label}: no output PDF");
    let out = Document::load(&output).unwrap_or_else(|e| panic!("{label}: output does not load: {e}"));
    assert_eq!(out.get_pages().len(), 2, "{label}");
    assert_eq!(summary.pages, 2, "{label}");
    assert_eq!(phases.lock().unwrap().contains(&"verify"), settings.conformance_check, "{label}: verify phase");
    assert!(!dir.file_names().iter().any(|n| n.ends_with(".jbjtmp")), "{label}: temporary file left");
    (summary, out, dir)
}

fn assert_verified(label: &str, summary: &Summary) {
    assert!(summary.verified_pages >= 1, "{label}: {summary:?}");
    assert_eq!(summary.verified_pages, 2, "{label}: both pages were changed: {summary:?}");
    assert_eq!(summary.removed, 1, "{label}: bleed strip: {summary:?}");
    assert!(summary.resampled >= 3, "{label}: line art ×2 + stencil: {summary:?}");
}

#[test]
fn e2e_copydot_default_passes() {
    let s = e2e_settings(1200.0, 1200.0);
    assert_eq!(s.algorithm, "copydot", "default algorithm");
    let (summary, _, _dir) = run_manga("copydot", &s, false);
    assert_verified("copydot", &summary);
}

#[test]
fn e2e_mitchell_blue_noise_on_asymmetric_printer_passes() {
    let s = Settings { algorithm: "mitchell".into(), dither_mode: "bluenoise".into(), ..e2e_settings(1200.0, 600.0) };
    let (summary, _, _dir) = run_manga("nuvera", &s, false);
    assert_verified("nuvera", &summary);
}

#[test]
fn e2e_lightened_k_ink_device_gray_passes() {
    let s = Settings {
        lighten_solid_blacks: true,
        rewrite_black: true,
        mask_black_level: 0.8,
        device_gray: true,
        ..e2e_settings(1200.0, 1200.0)
    };
    let (summary, _, _dir) = run_manga("blacks", &s, false);
    assert_verified("blacks", &summary);
    assert!(summary.lightened >= 1, "{summary:?}");
    assert!(summary.device_gray >= 1, "{summary:?}");
}

#[test]
fn e2e_grayscale_line_art_split_passes() {
    let s = Settings { grayscale: true, ..e2e_settings(1200.0, 1200.0) };
    let (summary, out, _dir) = run_manga("grayscale", &s, true);
    assert_verified("grayscale", &summary);
    assert!(summary.resampled >= 4, "gray image too: {summary:?}");
    let residue = out.objects.values().filter_map(|o| o.as_stream().ok()).any(|st| {
        st.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(&b"Image"[..])
            && st.dict.get(b"BitsPerComponent").ok().and_then(|o| o.as_i64().ok()) == Some(8)
    });
    assert!(residue, "the 8-bit residue is kept under the new stencil");
}

#[test]
fn e2e_check_off_verifies_nothing() {
    let s = Settings { conformance_check: false, ..e2e_settings(1200.0, 1200.0) };
    let (summary, _, _dir) = run_manga("off", &s, false);
    assert_eq!(summary.verified_pages, 0, "{summary:?}");
    assert!(summary.resampled >= 3, "{summary:?}");
}

// ───────────────────────────── fault injection fixtures ─────────────────────────────

/// 1200 px on 144 pt = 600 dpi.
const FAULT_SIDE: usize = 1200;
const ART_CTM: [f64; 6] = [144.0, 0.0, 0.0, 144.0, 60.0, 60.0];
/// Every faulty page is the second of three, so the reported page number is meaningful.
const FAULT_PAGE: u32 = 2;
const PAGE_COUNT: u32 = 3;

/// How the "resampled" image is stored in the processed document.
#[derive(Clone, Copy, PartialEq)]
enum Pixels {
    Faithful,
    FlippedRows,
    InvertedDecode,
    /// Rows and columns swapped (a width / height or stride mix-up).
    Transposed,
    /// The lower half of the image left white (a truncated resample).
    LowerHalfBlank,
    /// Nothing left / everything black.
    Blank,
    Solid,
    /// The art moved by 3 pt inside an unchanged placement.
    ContentShifted,
}

/// An opaque white box over part of the image area, drawn before or after the image.
#[derive(Clone, Copy, PartialEq)]
enum WhiteBox {
    None,
    UnderImage,
    OverImage,
}

/// The parts of one processed page; `Default` is a faithful replacement.
struct Variant {
    ctm: [f64; 6],
    pixels: Pixels,
    /// Between the image and the balloon, outside any q…Q.
    leak_before_balloon: &'static str,
    /// Between the balloon and the dialogue, outside any q…Q.
    leak_before_text: &'static str,
    balloon_dx: f64,
    text_dx: f64,
    image_on_top: bool,
    white_box: WhiteBox,
    /// The image is a stencil mask painted with this fill (`None`: an opaque DeviceGray image).
    stencil_fill: Option<&'static str>,
}

impl Default for Variant {
    fn default() -> Self {
        Self {
            ctm: ART_CTM,
            pixels: Pixels::Faithful,
            leak_before_balloon: "",
            leak_before_text: "",
            balloon_dx: 0.0,
            text_dx: 0.0,
            image_on_top: false,
            white_box: WhiteBox::None,
            stencil_fill: None,
        }
    }
}

/// The image stream of a variant: an opaque DeviceGray image, or a stencil when it has a fill.
fn variant_image(side: usize, data: Vec<u8>, v: &Variant) -> Stream {
    let mut image = gray_image_1bit(side, data);
    if v.stencil_fill.is_some() {
        image.dict.remove(b"ColorSpace");
        image.dict.set("ImageMask", true);
    }
    image
}

/// The dialogue deliberately sets no colour: it relies on the page's initial black fill, so a
/// colour leaked by a rewrite shows on it.
fn page_content(name: &str, v: &Variant) -> String {
    let m = v.ctm.map(|x| x.to_string()).join(" ");
    let fill = v.stencil_fill.unwrap_or("");
    let mut image = format!("q 55 55 154 154 re W n q {fill} {m} cm /{name} Do Q Q");
    let white = "q 1 g 70 155 50 40 re f Q"; // inside the image, clear of the balloon
    match v.white_box {
        WhiteBox::None => {}
        WhiteBox::UnderImage => image = format!("{white} {image}"),
        WhiteBox::OverImage => image = format!("{image} {white}"),
    }
    let bx = 90.0 + v.balloon_dx;
    let balloon = format!("q 1 g {bx} 90 130 60 re f 0 G 2 w {bx} 90 130 60 re S Q");
    let text = format!(
        "BT /F1 14 Tf {} 115 Td (Ciao!) Tj ET BT /F1 14 Tf {} 250 Td (Capitolo 1) Tj ET",
        130.0 + v.text_dx,
        40.0 + v.text_dx
    );
    let mut content = format!("{image} {} {balloon} {} {text}", v.leak_before_balloon, v.leak_before_text);
    if v.image_on_top {
        content = format!("{balloon} {text} {image}");
    }
    content
}

struct Fixture {
    orig: Document,
    out: Document,
    plan: ConformancePlan,
}

/// Three pages. The processed document has every image doubled to 1200 dpi (nearest
/// neighbour, so a faithful page is exact); `fault` applies to `FAULT_PAGE` only. The plan
/// declares what is really written, as the job does (`target_ctm` = the new draw).
fn fixture(fault: Variant) -> Fixture {
    fixture_with(Variant::default(), fault)
}

/// As [`fixture`], with the original of `FAULT_PAGE` drawn as `orig_fault` (box order, stencil fill).
fn fixture_with(orig_fault: Variant, fault: Variant) -> Fixture {
    let mut orig = Document::with_version("1.6");
    let pages = orig.new_object_id();
    let font = helvetica(&mut orig);
    let source = pack(FAULT_SIDE, 0, |x, y| manga_black(x, y, FAULT_SIDE));
    let mut page_ids = Vec::new();
    let mut orig_images = Vec::new();
    let faithful = Variant::default();
    for i in 0..PAGE_COUNT {
        let ov = if i + 1 == FAULT_PAGE { &orig_fault } else { &faithful };
        let image = orig.add_object(variant_image(FAULT_SIDE, source.clone(), ov));
        orig_images.push(image);
        let content = page_content("Im0", ov);
        page_ids.push(add_page(&mut orig, pages, &content, dictionary! { "Im0" => image }, font));
    }
    finish_document(&mut orig, pages, &page_ids);

    let mut out = orig.clone();
    let mut plan = ConformancePlan { modified_pages: (1..=PAGE_COUNT).collect(), ..Default::default() };
    for (i, &page_id) in page_ids.iter().enumerate() {
        let page = i as u32 + 1;
        let v = if page == FAULT_PAGE { &fault } else { &faithful };
        let side = FAULT_SIDE * 2;
        let pixels = v.pixels;
        let data = pack(side, 0, |x, y| match pixels {
            Pixels::FlippedRows => manga_black(x / 2, (side - 1 - y) / 2, FAULT_SIDE),
            Pixels::Transposed => manga_black(y / 2, x / 2, FAULT_SIDE),
            Pixels::LowerHalfBlank => y < side / 2 && manga_black(x / 2, y / 2, FAULT_SIDE),
            Pixels::Blank => false,
            Pixels::Solid => true,
            Pixels::ContentShifted => manga_black(x.saturating_sub(50) / 2, y / 2, FAULT_SIDE),
            Pixels::Faithful | Pixels::InvertedDecode => manga_black(x / 2, y / 2, FAULT_SIDE),
        });
        let mut image = variant_image(side, data, v);
        if v.pixels == Pixels::InvertedDecode {
            image.dict.set("Decode", vec![Object::Integer(1), Object::Integer(0)]);
        }
        let new_image = out.add_object(image);
        let contents = out.add_object(Stream::new(Dictionary::new(), page_content("JBJ_Im0_1", v).into_bytes()));
        let dict = out.get_dictionary_mut(page_id).expect("page");
        dict.set("Contents", contents);
        dict.set(
            "Resources",
            dictionary! { "XObject" => dictionary! { "JBJ_Im0_1" => new_image }, "Font" => dictionary! { "F1" => font } },
        );
        plan.touched_orig_xobjects.insert(orig_images[i]);
        plan.touched_out_xobjects.insert(new_image);
        plan.replaced_images.push(ReplacedImageCheck {
            page,
            orig_ctm: ART_CTM,
            target_ctm: v.ctm,
            rotation: 0.0,
            page_res_x: 1200.0,
            page_res_y: 1200.0,
            resize_factor: 0.5,
            tiled: false,
        });
    }
    Fixture { orig, out, plan }
}

fn verify(f: &Fixture, capture_debug: bool) -> Result<usize, ConformanceError> {
    conform::verify_modified_pages(&f.orig, &f.out, &f.plan, &Settings::default(), capture_debug, &AtomicBool::new(false), &|_, _| {})
}

/// The refusal of a faulty fixture, checked for kind and page.
fn refused(label: &str, fault: Variant, kind: ConformanceFailureKind) -> ConformanceFailure {
    match verify(&fixture(fault), true) {
        Err(ConformanceError::Failed(f)) => {
            assert_eq!(f.kind, kind, "{label}: {}", f.detail);
            assert_eq!(f.page, FAULT_PAGE, "{label}: {}", f.detail);
            f
        }
        other => panic!("{label}: expected a {kind:?} failure, got {other:?}"),
    }
}

/// Positive control: without it, a broken fixture would make every fault test pass.
#[test]
fn faithful_fixture_passes() {
    let verified = verify(&fixture(Variant::default()), true).unwrap_or_else(|e| panic!("faithful fixture refused: {e}"));
    assert_eq!(verified, PAGE_COUNT as usize);
}

// ───────────────────────────── 2. check 1: overlay ─────────────────────────────

#[test]
fn moved_helvetica_text_is_an_overlay_failure() {
    let f = refused("text +1.5 pt", Variant { text_dx: 1.5, ..Default::default() }, ConformanceFailureKind::Overlay);
    assert!(f.detail.contains("without the bitmaps"), "{}", f.detail);
}

#[test]
fn moved_balloon_is_an_overlay_failure() {
    let f = refused("balloon +1.5 pt", Variant { balloon_dx: 1.5, ..Default::default() }, ConformanceFailureKind::Overlay);
    assert!(f.detail.contains("without the bitmaps"), "{}", f.detail);
}

#[test]
fn leaked_matrix_is_an_overlay_failure() {
    let fault = Variant { leak_before_balloon: "1 0 0 1 1.5 0 cm", ..Default::default() };
    refused("leaked cm", fault, ConformanceFailureKind::Overlay);
}

#[test]
fn leaked_fill_colour_is_an_overlay_failure() {
    let fault = Variant { leak_before_text: "0.5 g", ..Default::default() };
    refused("leaked fill colour", fault, ConformanceFailureKind::Overlay);
}

#[test]
fn bitmap_over_balloon_and_text_is_an_overlay_failure() {
    let f = refused("z-order", Variant { image_on_top: true, ..Default::default() }, ConformanceFailureKind::Overlay);
    assert!(f.detail.contains("white paper"), "{}", f.detail);
}

// ───────────────────────────── 3. check 2: image ─────────────────────────────

#[test]
fn image_moved_by_3pt_is_an_image_failure() {
    let mut ctm = ART_CTM;
    ctm[4] += 3.0;
    let f = refused("image +3 pt", Variant { ctm, ..Default::default() }, ConformanceFailureKind::Image);
    assert!(f.detail.contains("moved"), "{}", f.detail);
}

/// Same page-space box, negative `d`: the geometry is right, only the look gives it away.
#[test]
fn image_mirrored_by_its_matrix_is_an_image_failure() {
    let ctm = [144.0, 0.0, 0.0, -144.0, 60.0, 204.0];
    refused("negative d", Variant { ctm, ..Default::default() }, ConformanceFailureKind::Image);
}

#[test]
fn upside_down_pixels_are_an_image_failure() {
    refused("flipped rows", Variant { pixels: Pixels::FlippedRows, ..Default::default() }, ConformanceFailureKind::Image);
}

#[test]
fn inverted_decode_is_an_image_failure() {
    let f = refused("Decode [1 0]", Variant { pixels: Pixels::InvertedDecode, ..Default::default() }, ConformanceFailureKind::Image);
    assert!(f.detail.contains("inverted"), "{}", f.detail);
}

// ── broken resamples: each must be refused by check 2B ──

#[test]
fn transposed_pixels_are_an_image_failure() {
    refused("transposed", Variant { pixels: Pixels::Transposed, ..Default::default() }, ConformanceFailureKind::Image);
}

#[test]
fn truncated_image_is_an_image_failure() {
    refused("lower half blank", Variant { pixels: Pixels::LowerHalfBlank, ..Default::default() }, ConformanceFailureKind::Image);
}

#[test]
fn blank_image_is_an_image_failure() {
    refused("blank", Variant { pixels: Pixels::Blank, ..Default::default() }, ConformanceFailureKind::Image);
}

#[test]
fn solid_black_image_is_an_image_failure() {
    refused("solid", Variant { pixels: Pixels::Solid, ..Default::default() }, ConformanceFailureKind::Image);
}

#[test]
fn art_shifted_inside_its_box_is_an_image_failure() {
    refused("content +3 pt", Variant { pixels: Pixels::ContentShifted, ..Default::default() }, ConformanceFailureKind::Image);
}

// ── integration in the page: z-order and colour ──

/// The original draws the image over a white box; the processed page puts the box on top.
#[test]
fn bitmap_ended_under_an_opaque_box_is_an_image_failure() {
    let orig = Variant { white_box: WhiteBox::UnderImage, ..Default::default() };
    let out = Variant { white_box: WhiteBox::OverImage, ..Default::default() };
    match verify(&fixture_with(orig, out), true) {
        Err(ConformanceError::Failed(f)) => {
            assert_eq!(f.kind, ConformanceFailureKind::Image, "{}", f.detail);
            assert_eq!(f.page, FAULT_PAGE);
        }
        other => panic!("expected an image failure, got {other:?}"),
    }
}

/// A red stencil mask (the caller's fill) that comes out black.
#[test]
fn coloured_stencil_printed_black_is_an_image_failure() {
    let red = Variant { stencil_fill: Some("0.85 0.1 0.1 rg"), ..Default::default() };
    let black = Variant { stencil_fill: Some("0 g"), ..Default::default() };
    match verify(&fixture_with(red, black), true) {
        Err(ConformanceError::Failed(f)) => {
            if let Some((a, b, _)) = f.debug_images.as_ref() {
                for (n, im) in [("a", a), ("b", b)] {
                    let mut v = format!("P5\n{} {}\n255\n", im.width, im.height).into_bytes();
                    v.extend_from_slice(&im.pixels);
                    std::fs::write(format!("/tmp/jbj_dbg_{n}_{}.pgm", f.detail.len()), v).unwrap();
                }
            }
            assert_eq!(f.kind, ConformanceFailureKind::Image, "{}", f.detail);
            assert!(f.detail.contains("lost its colour"), "{}", f.detail);
        }
        other => panic!("expected an image failure, got {other:?}"),
    }
    // the same red stencil kept red passes
    let red2 = Variant { stencil_fill: Some("0.85 0.1 0.1 rg"), ..Default::default() };
    let red3 = Variant { stencil_fill: Some("0.85 0.1 0.1 rg"), ..Default::default() };
    verify(&fixture_with(red2, red3), true).unwrap_or_else(|e| panic!("faithful red stencil refused: {e}"));
}

// ───────────────────────────── diagnostics ─────────────────────────────

/// Checks a file made by `tiff::write_gray`: little-endian, one uncompressed 8-bit strip.
fn assert_gray_tiff(path: &Path, width: u32, height: u32, pixels: &[u8]) {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let u32_at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    assert_eq!(&b[..2], b"II");
    assert_eq!(u16_at(2), 42);
    let ifd = u32_at(4) as usize;
    let tags: std::collections::HashMap<u16, u32> = (0..usize::from(u16_at(ifd)))
        .map(|i| {
            let e = ifd + 2 + i * 12;
            let value = if u16_at(e + 2) == 3 { u32::from(u16_at(e + 8)) } else { u32_at(e + 8) };
            (u16_at(e), value)
        })
        .collect();
    assert_eq!((tags[&256], tags[&257]), (width, height), "size");
    assert_eq!((tags[&258], tags[&259], tags[&262], tags[&277]), (8, 1, 1, 1), "8-bit uncompressed gray");
    assert_eq!(tags[&279] as usize, width as usize * height as usize, "strip length");
    let start = tags[&273] as usize;
    assert_eq!(&b[start..start + tags[&279] as usize], pixels, "pixels");
}

/// Overlay failures (1A and 1B) and image failures (2A geometry, 2B visual) carry the three renders.
#[test]
fn failures_carry_debug_renders_that_make_valid_tiffs() {
    let mut moved_ctm = ART_CTM;
    moved_ctm[4] += 3.0;
    let cases = [
        ("1A", Variant { text_dx: 1.5, ..Default::default() }, ConformanceFailureKind::Overlay),
        ("1B", Variant { image_on_top: true, ..Default::default() }, ConformanceFailureKind::Overlay),
        ("2A", Variant { ctm: moved_ctm, ..Default::default() }, ConformanceFailureKind::Image),
        ("2B", Variant { pixels: Pixels::InvertedDecode, ..Default::default() }, ConformanceFailureKind::Image),
    ];
    for (label, fault, kind) in cases {
        let dir = TempDir::new(&format!("tiff-{label}"));
        let failure = refused(label, fault, kind);
        let (orig, out, diff) = failure.debug_images.as_ref().unwrap_or_else(|| panic!("{label}: no debug images"));
        for (suffix, image) in [("orig", orig), ("out", out), ("diff", diff)] {
            assert!(!image.pixels.is_empty(), "{label} {suffix}");
            assert_eq!((image.width, image.height), (orig.width, orig.height), "{label} {suffix}");
            assert_eq!(image.pixels.len(), image.width as usize * image.height as usize, "{label} {suffix}");
            let path = dir.path(&format!("Page_{}_conformita_{suffix}.tif", failure.page));
            std::fs::write(&path, tiff::write_gray(image.width, image.height, &image.pixels)).expect("write TIFF");
            assert_gray_tiff(&path, image.width, image.height, &image.pixels);
        }
        assert_ne!(orig.pixels, out.pixels, "{label}: the renders differ");
        assert!(diff.pixels.iter().any(|&p| p < 255), "{label}: the difference is marked");
        assert_eq!(
            dir.file_names(),
            ["Page_2_conformita_diff.tif", "Page_2_conformita_orig.tif", "Page_2_conformita_out.tif"],
            "{label}"
        );
    }
}

#[test]
fn no_debug_renders_unless_asked() {
    match verify(&fixture(Variant { text_dx: 1.5, ..Default::default() }), false) {
        Err(ConformanceError::Failed(f)) => assert!(f.debug_images.is_none()),
        other => panic!("{other:?}"),
    }
}

/// A sheared 1-bit draw on page 2 is never axis-flattened: JBJ keeps page 2 byte-for-byte
/// untouched (with "shear" warning), whether the conformance check is off or on.
#[test]
fn sheared_1bit_page_stays_untouched_byte_for_byte() {
    let dir = TempDir::new("sheared");
    let input = dir.path("storta.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let font = helvetica(&mut doc);
    let straight = doc.add_object(gray_image_1bit(SIDE, pack(SIDE, 0, |x, y| manga_black(x, y, SIDE))));
    let sheared = doc.add_object(gray_image_1bit(SIDE, pack(SIDE, 0, |x, y| manga_black(x, y, SIDE))));
    let page1 = add_page(
        &mut doc,
        pages,
        &format!("q {SIDE_PT} 0 0 {SIDE_PT} 60 60 cm /Im0 Do Q {E2E_BALLOON}"),
        dictionary! { "Im0" => straight },
        font,
    );
    let page2_bytes = format!("q {SIDE_PT} 0 70 {SIDE_PT} 50 60 cm /Im1 Do Q").into_bytes();
    let page2 = add_page(
        &mut doc,
        pages,
        std::str::from_utf8(&page2_bytes).unwrap(),
        dictionary! { "Im1" => sheared },
        font,
    );
    finish_document(&mut doc, pages, &[page1, page2]);
    doc.save(&input).expect("save sample");

    for (tag, conform_on, expected_verified) in [("off", false, 0usize), ("on", true, 1usize)] {
        let output = dir.path(&format!("Processed_storta_{tag}.pdf"));
        let settings = Settings { conformance_check: conform_on, ..e2e_settings(1200.0, 1200.0) };
        let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {})
            .unwrap_or_else(|e| panic!("{tag}: {e}"));
        assert_eq!(sum.untouched_pages, vec![2], "{tag}: {sum:?}");
        assert_eq!(sum.verified_pages, expected_verified, "{tag}: {sum:?}");
        let out = Document::load(&output).expect("load output");
        let p2_id = *out.get_pages().get(&2).expect("page 2");
        let cid = out.get_dictionary(p2_id).unwrap().get(b"Contents").unwrap().as_reference().unwrap();
        let raw = out.get_object(cid).unwrap().as_stream().unwrap().content.clone();
        assert_eq!(raw, page2_bytes, "{tag}: page 2 untouched byte-for-byte");
    }
}

/// Page 2 has a 1-bit DeviceGray bitmap whose /Decode paints mid-gray ink `[0.45 1]`: a tint,
/// not black printed as black, so DeviceGray leaves its gray as it is and the job passes. Then
/// a real refusal through the whole job (its new pixels inverted on purpose): no output PDF
/// exists on disk, while the diagnostic TIFFs for page 2 are written in `_jbj_debug/`.
#[test]
fn refused_job_leaves_no_output_pdf() {
    let dir = TempDir::new("refused");
    let (input, output) = (dir.path("tint.pdf"), dir.path("Processed_tint.pdf"));
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let font = helvetica(&mut doc);
    let p1_img = doc.add_object(gray_image_1bit(SIDE, pack(SIDE, 0, |x, y| manga_black(x, y, SIDE))));
    let tinted = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => SIDE as i64, "Height" => SIDE as i64,
            "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
            "Decode" => vec![0.45f32.into(), 1.0f32.into()],
        },
        pack(SIDE, 0, |x, y| manga_black(x, y, SIDE)),
    ));
    let page1 = add_page(
        &mut doc,
        pages,
        &format!("q {SIDE_PT} 0 0 {SIDE_PT} 60 60 cm /Im0 Do Q {E2E_BALLOON}"),
        dictionary! { "Im0" => p1_img },
        font,
    );
    let page2 = add_page(
        &mut doc,
        pages,
        &format!("q {SIDE_PT} 0 0 {SIDE_PT} 60 60 cm /Im1 Do Q"),
        dictionary! { "Im1" => tinted },
        font,
    );
    finish_document(&mut doc, pages, &[page1, page2]);
    doc.save(&input).expect("save sample");
    let before = std::fs::read(&input).expect("read input");

    let settings = Settings { debug: true, device_gray: true, ..e2e_settings(1200.0, 1200.0) };
    let ok_out = dir.path("ok").join("Processed_tint.pdf");
    std::fs::create_dir_all(ok_out.parent().unwrap()).unwrap();
    let sum = run(JobInput { input: input.clone(), output: ok_out.clone(), settings: &settings, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {})
        .unwrap_or_else(|e| panic!("the tint must be left as it is: {e}"));
    assert_eq!(sum.device_gray, 1, "only the black line art of page 1, not the tinted gray: {sum:?}");
    let ok_doc = Document::load(&ok_out).unwrap();
    let decodes: Vec<Vec<f32>> = ok_doc
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter_map(|st| st.dict.get(b"Decode").ok()?.as_array().ok().map(|a| a.iter().filter_map(|v| v.as_float().ok()).collect()))
        .collect();
    assert!(decodes.contains(&vec![0.45, 1.0]), "the tint keeps its /Decode: {decodes:?}");
    std::fs::remove_dir_all(dir.path("ok")).unwrap();

    let result = jbj_lib::job::run_with_fault(
        JobInput { input: input.clone(), output: output.clone(), settings: &settings, copy_if_unchanged: false },
        jbj_lib::job::FaultAt { page: 2, fault: jbj_lib::job::Fault::InvertPixels },
        &AtomicBool::new(false),
        &Log::none(),
        &|_| {},
    );
    match result {
        Err(JobError::Failed(code, detail)) => {
            assert_eq!(code, "conformanceImage", "{code}: {detail}");
            assert!(detail.starts_with("2: "), "page 2 is the faulty one: {detail}");
        }
        other => panic!("expected conformanceImage refusal, got {other:?}"),
    }
    assert!(!output.exists(), "no output PDF after a refusal");
    assert_eq!(dir.file_names(), ["Processed_tint_jbj_debug", "tint.pdf"], "only input and Debug folder");
    let dbg_files: Vec<String> = std::fs::read_dir(dir.path("Processed_tint_jbj_debug"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    for name in ["Page_2_conformita_orig.tif", "Page_2_conformita_out.tif", "Page_2_conformita_diff.tif"] {
        assert!(dbg_files.iter().any(|n| n == name), "missing {name} in {dbg_files:?}");
    }
    assert_eq!(std::fs::read(&input).expect("read input"), before, "input untouched");
}

#[test]
fn multiply_over_colored_background_with_blacks_passes() {
    let dir = TempDir::new("multiply");
    let (input, output) = (dir.path("mult.pdf"), dir.path("Processed_mult.pdf"));
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let font = helvetica(&mut doc);
    let gs = doc.add_object(dictionary! { "Type" => "ExtGState", "BM" => "Multiply" });
    let art = doc.add_object(gray_image_1bit(SIDE, pack(SIDE, 0, |x, y| manga_black(x, y, SIDE))));
    let c_stream = doc.add_object(Stream::new(
        Dictionary::new(),
        format!(
            "q 0.2 0.4 0.7 rg 50 50 160 160 re f Q \
             q /Mult gs {SIDE_PT} 0 0 {SIDE_PT} 60 60 cm /Im0 Do Q \
             {E2E_BALLOON}"
        )
        .into_bytes(),
    ));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c_stream,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! { "Im0" => art },
            "ExtGState" => dictionary! { "Mult" => gs },
            "Font" => dictionary! { "F1" => font },
        },
    });
    finish_document(&mut doc, pages, &[page]);
    doc.save(&input).expect("save sample");

    let settings = Settings {
        lighten_solid_blacks: true,
        black_coverage: 0.85,
        rewrite_black: true,
        mask_black_level: 0.8,
        device_gray: true,
        ..e2e_settings(1200.0, 1200.0)
    };
    let sum = run(JobInput { input, output: output.clone(), settings: &settings, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {})
        .expect("multiply backdrop with blacks should pass conformance");
    assert_eq!(sum.verified_pages, 1);
    assert!(output.is_file());
}

#[test]
fn sparse_nearly_white_page_flipped_detail_is_blocked() {
    let mut orig = Document::with_version("1.6");
    let pages = orig.new_object_id();
    let font = helvetica(&mut orig);
    let sparse = |flip: bool| {
        pack(FAULT_SIDE, 0, |x, y| {
            let yy = if flip { FAULT_SIDE - 1 - y } else { y };
            (40..120).contains(&x) && (40..120).contains(&yy)
        })
    };
    let im_o = orig.add_object(gray_image_1bit(FAULT_SIDE, sparse(false)));
    let p_o = add_page(&mut orig, pages, &format!("q 144 0 0 144 60 60 cm /Im0 Do Q {E2E_BALLOON}"), dictionary! { "Im0" => im_o }, font);
    finish_document(&mut orig, pages, &[p_o]);

    let mut out = orig.clone();
    let im_n = out.add_object(gray_image_1bit(FAULT_SIDE, sparse(true)));
    let contents = out.add_object(Stream::new(Dictionary::new(), format!("q 144 0 0 144 60 60 cm /JBJ_Im0_1 Do Q {E2E_BALLOON}").into_bytes()));
    let pd = out.get_dictionary_mut(p_o).unwrap();
    pd.set("Contents", contents);
    pd.set("Resources", dictionary! { "XObject" => dictionary! { "JBJ_Im0_1" => im_n }, "Font" => dictionary! { "F1" => font } });

    let plan = ConformancePlan {
        modified_pages: vec![1],
        touched_orig_xobjects: [im_o].into_iter().collect(),
        touched_out_xobjects: [im_n].into_iter().collect(),
        replaced_images: vec![ReplacedImageCheck {
            page: 1,
            orig_ctm: ART_CTM,
            target_ctm: ART_CTM,
            rotation: 0.0,
            page_res_x: 1200.0,
            page_res_y: 1200.0,
            resize_factor: 0.5,
            tiled: false,
        }],
        removed_draws: vec![],
        ..Default::default()
    };
    let res = conform::verify_modified_pages(&orig, &out, &plan, &Settings::default(), false, &AtomicBool::new(false), &|_, _| {});
    assert!(matches!(res, Err(ConformanceError::Failed(f)) if f.page == 1 && (f.kind == ConformanceFailureKind::Overlay || f.kind == ConformanceFailureKind::Image)));
}

/// Controlled stop inside the check itself: cancelled during "verify", nothing is saved.
#[test]
fn cancel_during_verification_leaves_no_output_pdf() {
    let dir = TempDir::new("cancel");
    let (input, output) = (dir.path("tavole.pdf"), dir.path("Processed_tavole.pdf"));
    write_manga_sample(&input, false);
    let cancel = AtomicBool::new(false);
    let settings = e2e_settings(1200.0, 1200.0);
    let result = run(JobInput { input, output: output.clone(), settings: &settings, copy_if_unchanged: false }, &cancel, &Log::none(), &|p| {
        if p.phase == "verify" {
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert!(matches!(result, Err(JobError::Cancelled)), "{result:?}");
    assert!(!output.exists());
    assert_eq!(dir.file_names(), ["tavole.pdf"]);
}

#[test]
fn colored_and_uncolored_tiling_patterns_resample_and_pass_conformance() {
    let dir = TempDir::new("tiling_patterns");
    let (input, output) = (dir.path("patterns.pdf"), dir.path("Processed_patterns.pdf"));
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let font = helvetica(&mut doc);

    // 300×300 px at 36×36 pt = 600 dpi; target 1200 dpi -> 600×600 px
    let pat_side = 300usize;
    let pixels = pack(pat_side, 0, |x, y| manga_black(x, y, pat_side));
    let pat1_im = doc.add_object(gray_image_1bit(pat_side, pixels.clone()));
    let pat1 = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
            "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
            "XStep" => 36, "YStep" => 36,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => pat1_im } },
        },
        b"q 36 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
    ));

    let pat2_mask = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => pat_side as i64, "Height" => pat_side as i64,
            "ImageMask" => true, "Decode" => vec![0.into(), 1.into()],
        },
        pixels,
    ));
    let pat2 = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "Pattern", "PatternType" => 1, "PaintType" => 2, "TilingType" => 1,
            "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
            "XStep" => 36, "YStep" => 36,
            "Resources" => dictionary! { "XObject" => dictionary! { "Mask0" => pat2_mask } },
        },
        b"q 36 0 0 36 0 0 cm /Mask0 Do Q".to_vec(),
    ));

    // Page 1 paints Pat1 under a non-identity CTM (pattern space still anchors to page default user space)
    let c1 = doc.add_object(Stream::new(
        Dictionary::new(),
        format!("q 2 0 0 2 50 50 cm /Pattern cs /Pat1 scn 0 0 80 80 re f Q {E2E_BALLOON}").into_bytes(),
    ));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c1,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "Pattern" => dictionary! { "Pat1" => pat1 }, "Font" => dictionary! { "F1" => font } },
    });

    // Page 2 paints uncolored stencil Pat2 with [ /Pattern /DeviceGray ] cs
    let c2 = doc.add_object(Stream::new(
        Dictionary::new(),
        format!("q [ /Pattern /DeviceGray ] cs 0.1 /Pat2 scn 40 40 160 160 re f Q {E2E_BALLOON}").into_bytes(),
    ));
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c2,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "Pattern" => dictionary! { "Pat2" => pat2 }, "Font" => dictionary! { "F1" => font } },
    });

    finish_document(&mut doc, pages, &[p1, p2]);
    doc.save(&input).expect("save patterns fixture");

    let settings = Settings {
        lighten_solid_blacks: true,
        black_coverage: 0.85,
        rewrite_black: true,
        mask_black_level: 0.8,
        device_gray: true,
        ..e2e_settings(1200.0, 1200.0)
    };
    let sum = run(JobInput { input, output: output.clone(), settings: &settings, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {})
        .expect("tiling patterns should resample and pass hayro conformance");
    assert_eq!(sum.resampled, 2, "{sum:?}");
    assert_eq!(sum.verified_pages, 2, "{sum:?}");

    let out = Document::load(&output).unwrap();
    let out_pages: Vec<_> = out.get_pages().into_values().collect();
    for (idx, &pid) in out_pages.iter().enumerate() {
        let res = out.get_page_resources(pid).unwrap().0.unwrap();
        let (_, pat_ref) = res.get(b"Pattern").unwrap().as_dict().unwrap().iter().next().unwrap();
        let pat_st = out.get_object(pat_ref.as_reference().unwrap()).unwrap().as_stream().unwrap();
        let xo = pat_st.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
        let (_, im_ref) = xo.iter().next().unwrap();
        let im = out.get_object(im_ref.as_reference().unwrap()).unwrap().as_stream().unwrap();
        assert_eq!(im.dict.get(b"Width").unwrap().as_i64().unwrap(), 600, "page {}", idx + 1);
        if idx == 1 {
            // PaintType 2 stream must never receive forbidden color operators
            let bytes = jbj_lib::pdf::content::stream_bytes(&out, pat_st).unwrap();
            let ops = jbj_lib::pdf::content::ops(&bytes).unwrap();
            for op in ops {
                assert!(!matches!(op.operator.as_slice(), b"g" | b"k" | b"rg" | b"cs" | b"CS"), "illegal op in PaintType 2 pattern: {:?}", String::from_utf8_lossy(&op.operator));
            }
        }
    }
}

// ───────────────────────────── 4. phase 2: removals in shared forms, in-place colour, removed ink ─────────────────────────────

/// One-page-per-content document over the manga artwork; returns the input path.
fn write_pages(dir: &TempDir, name: &str, build: impl FnOnce(&mut Document, ObjectId, ObjectId) -> Vec<ObjectId>) -> PathBuf {
    let path = dir.path(name);
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let font = helvetica(&mut doc);
    let kids = build(&mut doc, pages, font);
    finish_document(&mut doc, pages, &kids);
    doc.save(&path).expect("save sample");
    path
}

/// A form drawn inside the trim box on page 1 and in the bleed on page 2: the job splits it,
/// removes the draw on page 2 only, and the expected original copies the form for that use.
#[test]
fn e2e_removal_inside_a_shared_form_is_verified() {
    let dir = TempDir::new("shared-form-removal");
    let input = write_pages(&dir, "forma.pdf", |doc, pages, font| {
        let side = 400usize; // 48 pt = 600 dpi
        let art = doc.add_object(gray_image_1bit(side, pack(side, 0, |x, y| manga_black(x, y, side))));
        let form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 48.into(), 48.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "Art" => art } },
            },
            b"q 48 0 0 48 0 0 cm /Art Do Q".to_vec(),
        ));
        let p1 = add_page(doc, pages, &format!("q 1 0 0 1 60 60 cm /Fm Do Q {E2E_BALLOON}"), dictionary! { "Fm" => form }, font);
        let p2 = add_page(doc, pages, &format!("q 1 0 0 1 -38 120 cm /Fm Do Q {E2E_BALLOON}"), dictionary! { "Fm" => form }, font);
        vec![p1, p2]
    });
    let output = dir.path("Processed_forma.pdf");
    let s = e2e_settings(1200.0, 1200.0);
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((sum.removed, sum.resampled, sum.verified_pages), (1, 1, 2), "{sum:?}");
    assert!(output.is_file());
}

/// A stencil already at the printer resolution whose black only changes (K value, DeviceGray):
/// changed in place, now verified like a replaced draw.
#[test]
fn e2e_in_place_colour_change_is_verified() {
    let dir = TempDir::new("in-place");
    let input = write_pages(&dir, "colore.pdf", |doc, pages, font| {
        let side = 600usize; // 36 pt = 1200 dpi: no resample
        let mk = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64, "ImageMask" => true },
            pack(side, 0, |x, y| manga_black(x, y, side)),
        ));
        let p1 = add_page(doc, pages, &format!("q 0 0 0 1 k 36 0 0 36 60 60 cm /Mk Do Q {E2E_BALLOON}"), dictionary! { "Mk" => mk }, font);
        vec![p1]
    });
    for (label, s) in [
        ("K 85", Settings { rewrite_black: true, mask_black_level: 0.85, ..e2e_settings(1200.0, 1200.0) }),
        ("DeviceGray + K 85", Settings { rewrite_black: true, mask_black_level: 0.85, device_gray: true, ..e2e_settings(1200.0, 1200.0) }),
    ] {
        let tag = label.replace(' ', "_").replace('+', "");
        let output = dir.path(&format!("Processed_{tag}.pdf"));
        let log_dir = dir.path(&format!("log_{tag}"));
        let log = Log::open(Some(&log_dir), false);
        let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &log, &|_| {})
            .unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!((sum.resampled, sum.verified_pages), (0, 1), "{label}: {sum:?}");
        assert!(sum.recolored + sum.device_gray >= 1, "{label}: {sum:?}");
        // the in-place draw went through check 2B
        let text = std::fs::read_to_string(log_dir.join("jbj.log")).expect("job log");
        assert!(text.contains("1 replaced draw(s)") && text.contains("conformance 2B lowest correlation"), "{label}: {text}");
    }
}

/// An image 80 % in the bleed whose other 20 % prints solid black inside the trim box is not a
/// strip: it is kept (only images wholly outside the trim are removed) and the job passes.
/// The refusal of a removal that takes printed ink is covered in `conform.rs`
/// (`removal_with_ink_inside_the_trim_box_fails`).
#[test]
fn e2e_image_with_ink_inside_the_trim_box_is_kept() {
    let dir = TempDir::new("removed-ink");
    let input = write_pages(&dir, "striscia.pdf", |doc, pages, font| {
        let art = doc.add_object(gray_image_1bit(SIDE, pack(SIDE, 0, |x, y| manga_black(x, y, SIDE))));
        let solid = doc.add_object(gray_image_1bit(400, pack(400, 0, |_, _| true)));
        // 40 pt wide from x = −22: 8 pt inside the trim box (10 pt), 32 pt outside
        let content = format!("q {SIDE_PT} 0 0 {SIDE_PT} 60 60 cm /Im0 Do Q q 40 0 0 100 -22 100 cm /St Do Q {E2E_BALLOON}");
        vec![add_page(doc, pages, &content, dictionary! { "Im0" => art, "St" => solid }, font)]
    });
    let output = dir.path("Processed_striscia.pdf");
    let s = e2e_settings(1200.0, 1200.0);
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {})
        .unwrap_or_else(|e| panic!("job refused: {e}"));
    assert_eq!((sum.removed, sum.resampled, sum.verified_pages), (0, 2, 1), "{sum:?}");
    assert!(output.exists());
}

// ───────────────────────────── 5. phase 2: shared-form shapes and strong black settings ─────────────────────────────

fn art_form(doc: &mut Document, with_resources: bool) -> (ObjectId, ObjectId) {
    let side = 400usize; // 48 pt = 600 dpi
    let art = doc.add_object(gray_image_1bit(side, pack(side, 0, |x, y| manga_black(x, y, side))));
    let mut d = dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 48.into(), 48.into()] };
    if with_resources {
        d.set("Resources", dictionary! { "XObject" => dictionary! { "Art" => art } });
    }
    (doc.add_object(Stream::new(d, b"q 48 0 0 48 0 0 cm /Art Do Q".to_vec())), art)
}

fn run_probe(dir: &TempDir, input: PathBuf, s: &Settings) -> Result<Summary, JobError> {
    let output = dir.path("Processed_probe.pdf");
    let _ = std::fs::remove_file(&output);
    run(JobInput { input, output, settings: s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {})
}

/// The same form twice on one page: once inside the trim box, once in the bleed.
#[test]
fn e2e_form_twice_on_one_page_in_and_out_of_trim() {
    let dir = TempDir::new("probe-twice");
    let input = write_pages(&dir, "a.pdf", |doc, pages, font| {
        let (form, _) = art_form(doc, true);
        let c = format!("q 1 0 0 1 60 60 cm /Fm Do Q q 1 0 0 1 -38 120 cm /Fm Do Q {E2E_BALLOON}");
        vec![add_page(doc, pages, &c, dictionary! { "Fm" => form }, font)]
    });
    let sum = run_probe(&dir, input, &e2e_settings(1200.0, 1200.0)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((sum.removed, sum.resampled, sum.verified_pages), (1, 1, 1), "{sum:?}");
}

/// Nested forms: outer → inner → image; the outer one inside the trim on page 1, in the bleed on page 2.
#[test]
fn e2e_nested_forms_removed_on_one_page() {
    let dir = TempDir::new("probe-nested");
    let input = write_pages(&dir, "a.pdf", |doc, pages, font| {
        let (inner, _) = art_form(doc, true);
        let outer = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 48.into(), 48.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "In" => inner } },
            },
            b"q /In Do Q".to_vec(),
        ));
        let p1 = add_page(doc, pages, &format!("q 1 0 0 1 60 60 cm /Out Do Q {E2E_BALLOON}"), dictionary! { "Out" => outer }, font);
        let p2 = add_page(doc, pages, &format!("q 1 0 0 1 -38 120 cm /Out Do Q {E2E_BALLOON}"), dictionary! { "Out" => outer }, font);
        vec![p1, p2]
    });
    let sum = run_probe(&dir, input, &e2e_settings(1200.0, 1200.0)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((sum.removed, sum.resampled, sum.verified_pages), (1, 1, 2), "{sum:?}");
}

/// A form without /Resources of its own (uses the page's), shared in / out of trim.
#[test]
fn e2e_form_without_resources_removed_on_one_page() {
    let dir = TempDir::new("probe-nores");
    let input = write_pages(&dir, "a.pdf", |doc, pages, font| {
        let (form, art) = art_form(doc, false);
        let p1 = add_page(doc, pages, &format!("q 1 0 0 1 60 60 cm /Fm Do Q {E2E_BALLOON}"), dictionary! { "Fm" => form, "Art" => art }, font);
        let p2 = add_page(doc, pages, &format!("q 1 0 0 1 -38 120 cm /Fm Do Q {E2E_BALLOON}"), dictionary! { "Fm" => form, "Art" => art }, font);
        vec![p1, p2]
    });
    let sum = run_probe(&dir, input, &e2e_settings(1200.0, 1200.0)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((sum.removed, sum.verified_pages), (1, 2), "{sum:?}");
}

/// Strong black settings on the manga sample (bleed strip removed, solid blacks): the lost-ink
/// rule must not fire on what the settings do on purpose. Known limits of check 2B, older than
/// this rule and left to the threshold work: coverage 10 % ("shifted") and coverage 50 % with
/// K 10 % ("gone": 5 % of the ink is left) are refused.
#[test]
fn e2e_strong_black_settings_pass() {
    for (label, s) in [
        ("K 10 %", Settings { rewrite_black: true, mask_black_level: 0.1, ..e2e_settings(1200.0, 1200.0) }),
        ("K 10 % DeviceGray", Settings { rewrite_black: true, mask_black_level: 0.1, device_gray: true, ..e2e_settings(1200.0, 1200.0) }),
        ("holes 50 %", Settings { lighten_solid_blacks: true, black_coverage: 0.5, ..e2e_settings(1200.0, 1200.0) }),
        ("holes 25 %", Settings { lighten_solid_blacks: true, black_coverage: 0.25, ..e2e_settings(1200.0, 1200.0) }),
        ("holes 50 % + K 50 % at 600 dpi", Settings { lighten_solid_blacks: true, black_coverage: 0.5, rewrite_black: true, mask_black_level: 0.5, ..e2e_settings(600.0, 600.0) }),
    ] {
        let dir = TempDir::new("probe-black");
        let input = dir.path("tavole.pdf");
        write_manga_sample(&input, false);
        match run_probe(&dir, input, &s) {
            Ok(sum) => assert_eq!(sum.verified_pages, 2, "{label}: {sum:?}"),
            Err(e) => panic!("{label}: {e}"),
        }
    }
}

/// Regression (real books: HOMUNCULUS 8 p. 223, HunterXHunter 10 p. 1): a white stencil
/// knocking out a K 100 block, with the black stencil drawn over it. The blue-noise holes and
/// the K value belong to the black stencil only: holes in the white one would let the block
/// show through (ink on paper that is white in the original).
#[test]
fn e2e_white_stencil_over_solid_black_gets_no_holes() {
    let dir = TempDir::new("white-stencil");
    let input = write_pages(&dir, "bianco.pdf", |doc, pages, font| {
        let side = 600usize; // 72 pt = 600 dpi
        let white = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64, "ImageMask" => true },
            pack(side, 0, |x, y| (x / 40 + y / 40) % 3 == 0),
        ));
        let black = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64, "ImageMask" => true },
            pack(side, 0, |x, y| manga_black(x, y, side)),
        ));
        let content = format!(
            "0 0 0 1 k 50 50 120 120 re f \
             q 0 0 0 0 k 72 0 0 72 74 74 cm /Wh Do Q \
             q 0 0 0 1 k 72 0 0 72 74 74 cm /Bk Do Q {E2E_BALLOON}"
        );
        vec![add_page(doc, pages, &content, dictionary! { "Wh" => white, "Bk" => black }, font)]
    });
    // also a false alarm of check 1B before: the black stencil over the black block lightens
    // it on purpose (holes, K value), which "dark artwork away from bitmaps" took for a change
    for (label, s, lightened) in [
        ("plain", e2e_settings(1200.0, 1200.0), 0),
        ("holes", Settings { lighten_solid_blacks: true, ..e2e_settings(1200.0, 1200.0) }, 1),
        ("K 85", Settings { rewrite_black: true, mask_black_level: 0.85, ..e2e_settings(1200.0, 1200.0) }, 0),
        ("holes K 85 DeviceGray", Settings { lighten_solid_blacks: true, rewrite_black: true, mask_black_level: 0.85, device_gray: true, ..e2e_settings(1200.0, 1200.0) }, 1),
    ] {
        let sum = run_probe(&dir, input.clone(), &s).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!((sum.resampled, sum.lightened, sum.verified_pages), (2, lightened, 1), "{label}: only the black stencil gets holes: {sum:?}");
    }
}

// ───────────────────────────── bitmaps with transparent white (Giant Killing 60) ─────────────────────────────

/// A 1-bit image over a CMYK palette (index 0 = K 100, index 1 = white) whose stencil /Mask has
/// the image's own pixels: black opaque, white transparent. `mask_shift` moves the mask's
/// shapes, so it no longer follows the ink.
fn write_transparent_white(dir: &TempDir, mask_shift: usize) -> PathBuf {
    write_pages(dir, "gk.pdf", |doc, pages, font| {
        let side = 600usize; // 72 pt = 600 dpi
        let bits = pack(side, 0, |x, y| manga_black(x, y, side)); // black = bit 0 = index 0
        let mask_bits = pack(side, 0, |x, y| manga_black((x + mask_shift) % side, y, side)); // painted = bit 0 (Decode [0 1])
        let mask = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64, "ImageMask" => true },
            mask_bits,
        ));
        let im = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64, "BitsPerComponent" => 1,
                "ColorSpace" => vec![
                    Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), 1.into(),
                    Object::String(vec![0, 0, 0, 255, 0, 0, 0, 0], lopdf::StringFormat::Hexadecimal),
                ],
                "Mask" => mask,
            },
            bits,
        ));
        // a grey tint under the image: the white of the bitmap must let it show
        let content = format!("0 0 0 0.3 k 40 40 120 120 re f q 72 0 0 72 60 60 cm /Gk Do Q {E2E_BALLOON}");
        vec![add_page(doc, pages, &content, dictionary! { "Gk" => im }, font)]
    })
}

/// The saved image of page 1 and its /Mask stream.
fn image_and_mask(path: &Path) -> (Stream, Stream) {
    let out = Document::load(path).expect("output loads");
    let page = *out.get_pages().get(&1).unwrap();
    let xo = out.get_dictionary(page).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap().clone();
    let im = xo.iter().map(|(_, v)| out.dereference(v).unwrap().1.as_stream().unwrap().clone()).find(|s| s.dict.has(b"Mask")).expect("an image with /Mask");
    let mask = out.dereference(im.dict.get(b"Mask").unwrap()).unwrap().1.as_stream().unwrap().clone();
    (im, mask)
}

fn decoded_bits(s: &Stream, w: usize, h: usize) -> Vec<u8> {
    let filter = s.dict.get(b"Filter").ok().and_then(|f| f.as_name().ok()).unwrap_or(b"");
    if filter == b"CCITTFaxDecode" {
        let mut out = Vec::new();
        let bpr = w.div_ceil(8);
        fax::decoder::decode_g4(s.content.iter().copied(), w as u32, Some(h as u32), |tr| {
            let mut row = vec![0xFFu8; bpr];
            for (x, c) in fax::decoder::pels(tr, w as u32).enumerate() {
                if c == fax::Color::Black {
                    row[x / 8] &= !(0x80 >> (x % 8));
                }
            }
            out.extend(row);
        });
        out
    } else {
        s.decompressed_content().expect("flate")
    }
}

#[test]
fn e2e_bitmap_with_transparent_white_is_resampled_with_its_mask() {
    for (label, s) in [
        ("plain", e2e_settings(1200.0, 1200.0)),
        ("holes K DeviceGray", Settings { lighten_solid_blacks: true, rewrite_black: true, mask_black_level: 0.85, device_gray: true, ..e2e_settings(1200.0, 1200.0) }),
    ] {
        let dir = TempDir::new("transparent-white");
        let input = write_transparent_white(&dir, 0);
        let output = dir.path("Processed_probe.pdf");
        let sum = run_probe(&dir, input, &s).unwrap_or_else(|e| panic!("{label}: {e}"));
        assert_eq!((sum.resampled, sum.verified_pages, sum.untouched_pages.len()), (1, 1, 0), "{label}: {sum:?}");
        let (im, mask) = image_and_mask(&output);
        let dim = |s: &Stream, k: &[u8]| s.dict.get(k).unwrap().as_i64().unwrap() as usize;
        let (w, h) = (dim(&im, b"Width"), dim(&im, b"Height"));
        assert_eq!((w, h), (1200, 1200), "{label}");
        assert_eq!((dim(&mask, b"Width"), dim(&mask, b"Height")), (w, h), "{label}: the mask follows the new size");
        // same pixels: the image's ink is the mask's opaque part (both bit 0 here)
        let (a, b) = (decoded_bits(&im, w, h), decoded_bits(&mask, w, h));
        assert_eq!(a.len(), b.len(), "{label}");
        assert!(a == b, "{label}: mask and image pixels differ");
    }
}

#[test]
fn e2e_bitmap_with_another_mask_stays_untouched() {
    let dir = TempDir::new("other-mask");
    let input = write_transparent_white(&dir, 7);
    let sum = run_probe(&dir, input, &e2e_settings(1200.0, 1200.0)).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((sum.resampled, sum.untouched_pages.clone()), (0, vec![1]), "{sum:?}");
}

/// A 40-page book (several verification blocks), every page with its own 1-bit image to resample
/// and page 37 with a bleed strip removed: the block-wise check passes, and a fault injected on
/// page 35 (fifth block) is found there.
#[test]
fn e2e_block_wise_verification_across_blocks() {
    let dir = std::env::temp_dir().join(format!("jbj-conform-blocks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("book40.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let (w, h) = (300usize, 300usize);
    let row = w.div_ceil(8);
    let mut kids = Vec::new();
    for p in 0..40usize {
        // a different pattern on every page: an image is never shared
        let mut px = vec![0u8; row * h];
        for y in 0..h {
            for x in 0..w {
                if ((x / (4 + p % 5)) + (y / 6)) % 3 == 0 {
                    px[y * row + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        let im = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray", "Decode" => vec![1.into(), 0.into()] },
            px,
        ));
        let mut xo = dictionary! { "Im0" => im };
        let mut content = b"q 72 0 0 72 60 60 cm /Im0 Do Q".to_vec();
        if p == 36 {
            // a black strip in the bleed, outside the trim box: removed
            let strip = doc.add_object(Stream::new(
                dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 8, "Height" => 8, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
                vec![0u8; 8],
            ));
            xo.set("Strip", strip);
            content.extend_from_slice(b" q 4 0 0 100 1 50 cm /Strip Do Q");
        }
        let c = doc.add_object(Stream::new(Dictionary::new(), content));
        kids.push(Object::from(doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c,
            "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
            "TrimBox" => vec![10.into(), 10.into(), 190.into(), 190.into()],
            "Resources" => dictionary! { "XObject" => xo },
        })));
    }
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 40 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let s = e2e_settings(1200.0, 1200.0);
    let out = dir.join("Processed_book40.pdf");
    let sum = run(JobInput { input: input.clone(), output: out.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum.resampled, sum.removed, sum.verified_pages), (40, 1, 40), "{sum:?}");

    let out_f = dir.join("Processed_book40_fault.pdf");
    let r = jbj_lib::job::run_with_fault(
        JobInput { input, output: out_f.clone(), settings: &s, copy_if_unchanged: false },
        jbj_lib::job::FaultAt { page: 35, fault: jbj_lib::job::Fault::InvertPixels },
        &AtomicBool::new(false),
        &Log::none(),
        &|_| {},
    );
    assert!(matches!(&r, Err(JobError::Failed(code, d)) if code.starts_with("conformance") && d.starts_with("35:")), "{r:?}");
    assert!(!out_f.exists());
}
