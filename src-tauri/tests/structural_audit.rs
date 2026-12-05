//! Structural audit of the saved file (`pdf::audit`), always on: an original and a "saved" PDF
//! written by hand with one fault each, read back from disk exactly as the job does.

use jbj_lib::job::{run, JobInput};
use jbj_lib::log::Log;
use jbj_lib::pdf::audit::{audit_saved_file, AuditError, AuditRules};
use jbj_lib::pdf::scan::{load, scan, ScanOptions};
use jbj_lib::settings::{Printer, Settings};
use lopdf::{dictionary, Document, Object, Stream};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("jbj-audit-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

/// 600 dpi in the original: 600 px on 72 pt.
const SIDE: usize = 600;

fn opts() -> ScanOptions {
    ScanOptions {
        res_x: 1200.0,
        res_y: 1200.0,
        enable_resize: true,
        remove_outside_trim: true,
        grayscale: false,
        lighten_solid_blacks: false,
        rewrite_black: false,
        device_gray: false,
        jbig2: false,
    }
}

fn rules() -> AuditRules {
    AuditRules {
        enable_resize: true,
        remove_outside_trim: true,
        grayscale: false,
        lighten_solid_blacks: false,
        rewrite_black: false,
        black_level: 1.0,
        device_gray: false,
    }
}

/// How one draw of the test page is written.
#[derive(Clone)]
struct Draw {
    /// `cm` of the draw.
    ctm: [f64; 6],
    width: usize,
    /// Image dictionary extras.
    stencil: bool,
    decode: Option<[f64; 2]>,
    /// Fill set before the draw (stencils).
    fill: &'static str,
}

impl Draw {
    fn image(x: f64) -> Self {
        Draw { ctm: [72.0, 0.0, 0.0, 72.0, x, 100.0], width: SIDE, stencil: false, decode: None, fill: "" }
    }
    /// The same draw resampled to 1200 dpi.
    fn resampled(mut self) -> Self {
        self.width = SIDE * 2;
        self
    }
}

/// A one-page PDF (MediaBox = TrimBox = 400×300 pt) with the given draws.
fn write_pdf(path: &PathBuf, draws: &[Draw]) {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let mut xobjects = lopdf::Dictionary::new();
    let mut content = String::new();
    for (i, d) in draws.iter().enumerate() {
        let row = d.width.div_ceil(8);
        // a diagonal so the samples are not uniform; the same pixels for the same size
        let mut data = vec![0xFFu8; row * d.width];
        for y in 0..d.width {
            data[y * row + (y * 7 % d.width) / 8] &= !(0x80 >> ((y * 7 % d.width) % 8));
        }
        let mut dict = dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => d.width as i64, "Height" => d.width as i64 };
        if d.stencil {
            dict.set("ImageMask", true);
        } else {
            dict.set("BitsPerComponent", 1);
            dict.set("ColorSpace", "DeviceGray");
        }
        if let Some([a, b]) = d.decode {
            dict.set("Decode", vec![Object::Real(a as f32), Object::Real(b as f32)]);
        }
        let id = doc.add_object(Stream::new(dict, data));
        let name = format!("Im{i}");
        xobjects.set(name.clone(), id);
        let m: Vec<String> = d.ctm.iter().map(|v| format!("{v}")).collect();
        content.push_str(&format!("q {} {} cm /{name} Do Q ", d.fill, m.join(" ")));
    }
    let c = doc.add_object(Stream::new(lopdf::Dictionary::new(), content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 400.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => xobjects },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(path).unwrap();
}

/// Audits `saved` against `orig` through files on disk.
fn audit(tag: &str, orig: &[Draw], saved: &[Draw], rules: &AuditRules) -> Result<(), String> {
    let (po, ps) = (tmp(&format!("{tag}_orig.pdf")), tmp(&format!("{tag}_saved.pdf")));
    write_pdf(&po, orig);
    write_pdf(&ps, saved);
    let o = scan(&load(&po).unwrap(), &opts(), |_, _| {}).unwrap();
    match audit_saved_file(&ps, &o.draws, &o.unreadable_pages, o.pages, rules, &AtomicBool::new(false)) {
        Ok(_) => Ok(()),
        Err(AuditError::Failed(f)) => Err(format!("page {}: {}", f.page, f.detail)),
        Err(e) => Err(format!("{e:?}")),
    }
}

/// Inside the trim box, and a bleed strip right of it.
fn original() -> Vec<Draw> {
    vec![Draw::image(50.0), Draw { ctm: [72.0, 0.0, 0.0, 72.0, 405.0, 100.0], ..Draw::image(0.0) }]
}

#[test]
fn faithful_saved_file_passes() {
    audit("ok", &original(), &[Draw::image(50.0).resampled()], &rules()).unwrap();
}

#[test]
fn image_inside_the_trim_box_removed_fails() {
    let e = audit("gone", &original(), &[], &rules()).unwrap_err();
    assert!(e.contains("missing or moved"), "{e}");
}

#[test]
fn bleed_strip_kept_when_removal_is_off() {
    let r = AuditRules { remove_outside_trim: false, ..rules() };
    let e = audit("strip", &original(), &[Draw::image(50.0).resampled()], &r).unwrap_err();
    assert!(e.contains("#2"), "{e}");
}

#[test]
fn image_moved_by_a_millimetre_fails() {
    let mut moved = Draw::image(50.0).resampled();
    moved.ctm[4] += 2.83;
    let e = audit("moved", &original(), &[moved], &rules()).unwrap_err();
    assert!(e.contains("missing or moved"), "{e}");
}

#[test]
fn wrong_resolution_in_the_right_box_fails() {
    // 1.5× the pixels in the same 72 pt: 900 dpi instead of 1200
    let d = Draw { width: SIDE * 3 / 2, ..Draw::image(50.0) };
    let e = audit("dpi", &original(), &[d], &rules()).unwrap_err();
    assert!(e.contains("dpi"), "{e}");
}

#[test]
fn inverted_polarity_fails() {
    let d = Draw { decode: Some([1.0, 0.0]), ..Draw::image(50.0).resampled() };
    let e = audit("inverted", &original(), &[d], &rules()).unwrap_err();
    assert!(e.contains("inverted"), "{e}");
}

#[test]
fn coloured_stencil_printed_black_fails() {
    let red = Draw { stencil: true, fill: "1 0 0 rg", ..Draw::image(50.0) };
    let black = Draw { fill: "0 g", ..red.clone().resampled() };
    let r = AuditRules { rewrite_black: true, black_level: 0.85, device_gray: true, ..rules() };
    let e = audit("red", std::slice::from_ref(&red), &[black], &r).unwrap_err();
    assert!(e.contains("colour of stencil"), "{e}");
    // a black stencil at the K value asked passes
    let k = Draw { stencil: true, fill: "0 0 0 1 k", ..Draw::image(50.0) };
    let k85 = Draw { fill: "0 0 0 0.85 k", ..k.clone().resampled() };
    audit("k85", &[k], &[k85], &r).unwrap();
}

#[test]
fn unreadable_saved_file_is_reported() {
    let po = tmp("unreadable_orig.pdf");
    write_pdf(&po, &original());
    let o = scan(&load(&po).unwrap(), &opts(), |_, _| {}).unwrap();
    let ps = tmp("unreadable_saved.pdf");
    std::fs::write(&ps, b"%PDF-1.6\nnot a pdf\n%%EOF\n").unwrap();
    assert!(matches!(audit_saved_file(&ps, &o.draws, &o.unreadable_pages, o.pages, &rules(), &AtomicBool::new(false)), Err(AuditError::Unreadable(_))));
}

/// Regression: 1 bit per component in DeviceCMYK (4 bits per pixel) was read and written as
/// one bit per pixel (cut, misread samples). It is now left untouched with its page.
#[test]
fn one_bit_cmyk_image_is_left_untouched() {
    let (input, output) = (tmp("cmyk1.pdf"), tmp("Processed_cmyk1.pdf"));
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let px = 300usize; // 300 dpi on 72 pt: would be resampled
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => px as i64, "Height" => px as i64, "BitsPerComponent" => 1, "ColorSpace" => "DeviceCMYK" },
        vec![0x11u8; (px * 4).div_ceil(8) * px],
    ));
    let c = doc.add_object(Stream::new(lopdf::Dictionary::new(), b"q 72 0 0 72 50 50 cm /Im0 Do Q".to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let s = Settings {
        printers: vec![Printer { name: "Test".into(), x: 1200.0, y: 1200.0 }],
        selected_printer: 0,
        device_gray: true,
        ..Settings::default()
    };
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum.resampled, sum.device_gray, sum.untouched_pages.clone()), (0, 0, vec![1]), "{sum:?}");
    let out = Document::load(&output).unwrap();
    let st = out.objects.values().filter_map(|o| o.as_stream().ok()).find(|s| s.dict.get(b"Subtype").ok().and_then(|x| x.as_name().ok()) == Some(b"Image")).unwrap();
    assert_eq!(st.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceCMYK");
    assert_eq!(st.dict.get(b"Width").unwrap().as_i64().unwrap(), px as i64);
}
