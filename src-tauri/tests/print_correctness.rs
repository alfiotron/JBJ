//! Print correctness on generated PDFs, each case run as a whole job with the conformance check
//! on (hayro renders of original and output compared, independent of the rewriting code):
//! - rotated opaque bitmaps are clipped to their original rectangle (no white corners);
//! - 1-bit Separation images keep sample 0 as paper (no spot-ink corners);
//! - an image only partly in the bleed is kept (the part inside the trim may print);
//! - `/UserUnit` pages are resampled to the real printer resolution;
//! - CCITT Group 3 images without end-of-line codes (the PDF default) are read and resampled;
//! - "Converti in DeviceGray" leaves a black-on-yellow palette as it is (the yellow is not paper);
//! - DeviceGray, the blue-noise holes and the K value touch only black printed as black: masks
//!   in a process colour, a spot plate, a palette, a rich black or a tint of black stay as they are.

use jbj_lib::imaging::tiff::Bitmap;
use jbj_lib::job::{run, JobInput, Summary};
use jbj_lib::log::Log;
use jbj_lib::pdf::colorspace;
use jbj_lib::pdf::extract;
use jbj_lib::pdf::scan::{load, scan, ScanOptions};
use jbj_lib::settings::{Printer, Settings};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("jbj-print-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

fn settings() -> Settings {
    Settings {
        printers: vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }],
        selected_printer: 0,
        enable_resize: true,
        enable_remove_strips: true,
        conformance_check: true,
        ..Settings::default()
    }
}

/// Packed 1-bit rows: `ink(x, y)` → sample `ink_bit`, else the other value.
fn pack(w: usize, h: usize, ink_bit: u8, ink: impl Fn(usize, usize) -> bool) -> Vec<u8> {
    let row = w.div_ceil(8);
    let mut data = vec![0u8; row * h];
    for y in 0..h {
        for x in 0..w {
            let bit = if ink(x, y) { ink_bit } else { 1 - ink_bit };
            if bit == 1 {
                data[y * row + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    data
}

/// Frame + chequer: line art with ink on every edge and paper inside the cells.
fn art(x: usize, y: usize, side: usize) -> bool {
    x < 6 || y < 6 || x >= side - 6 || y >= side - 6 || ((x / 40 + y / 40) % 2 == 0 && x % 40 < 30 && y % 40 < 30)
}

fn image(doc: &mut Document, side: usize, cs: Object, data: Vec<u8>) -> ObjectId {
    doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64, "BitsPerComponent" => 1, "ColorSpace" => cs },
        data,
    ))
}

/// One 300×300 pt page (trim 10..290) with `content` and `xobjects`; `page_extra` is merged into the page dictionary.
fn one_page(path: &std::path::Path, doc: &mut Document, content: &str, xobjects: Dictionary, page_extra: Dictionary) {
    let pages = doc.new_object_id();
    let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
    let mut page = dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "TrimBox" => vec![10.into(), 10.into(), 290.into(), 290.into()],
        "Resources" => dictionary! { "XObject" => xobjects },
    };
    for (k, v) in page_extra.into_iter() {
        page.set(k, v);
    }
    let p = doc.add_object(page);
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(path).unwrap();
}

fn run_job(label: &str, input: &std::path::Path, s: &Settings) -> (Summary, Document) {
    let output = tmp(&format!("Processed_{label}.pdf"));
    let sum = run(JobInput { input: input.to_path_buf(), output: output.clone(), settings: s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {})
        .unwrap_or_else(|e| panic!("{label}: job refused: {e}"));
    (sum, load(&output).unwrap())
}

/// The page's content, decoded.
fn page_content(doc: &Document) -> String {
    let page = *doc.get_pages().values().next().unwrap();
    String::from_utf8_lossy(&doc.get_page_content(page)).into_owned()
}

/// The page's image XObjects with their resolved colour space.
fn page_images(doc: &Document) -> Vec<(Stream, Option<colorspace::ColorSpaceInfo>)> {
    let page = *doc.get_pages().values().next().unwrap();
    let (res, _) = doc.get_page_resources(page).unwrap();
    let xo = res.unwrap().get(b"XObject").unwrap();
    let xo = doc.dereference(xo).unwrap().1.as_dict().unwrap();
    xo.iter()
        .filter_map(|(_, o)| {
            let st = doc.dereference(o).ok()?.1.as_stream().ok()?.clone();
            let cs = st.dict.get(b"ColorSpace").ok().and_then(|c| colorspace::read(doc, c, None, 0));
            Some((st, cs))
        })
        .collect()
}

fn ink_at(bm: &Bitmap, x: u32, y: u32) -> bool {
    let row = (bm.width as usize).div_ceil(8);
    let bit = (bm.data[y as usize * row + x as usize / 8] >> (7 - x % 8)) & 1;
    bit != bm.photometric
}

/// 7° turn of a `side_pt` square at (tx, ty).
fn turned(side_pt: f64, tx: f64, ty: f64) -> String {
    let (s, c) = 7f64.to_radians().sin_cos();
    format!("{} {} {} {} {tx} {ty} cm", side_pt * c, side_pt * s, -side_pt * s, side_pt * c)
}

#[test]
fn rotated_opaque_bitmap_does_not_paint_white_corners() {
    let input = tmp("rot_opaque.pdf");
    let mut doc = Document::with_version("1.6");
    let side = 600; // 72 pt = 600 dpi
    let im = image(&mut doc, side, "DeviceGray".into(), pack(side, side, 0, |x, y| art(x, y, side)));
    // a mid-gray panel under the turned line art: white corners would show on it
    let content = format!("q 0.5 g 40 40 220 220 re f Q q {} /Im0 Do Q", turned(72.0, 120.0, 110.0));
    one_page(&input, &mut doc, &content, dictionary! { "Im0" => im }, Dictionary::new());
    let (sum, out) = run_job("rot_opaque", &input, &settings());
    assert_eq!((sum.resampled, sum.verified_pages), (1, 1), "{sum:?}");
    let content = page_content(&out);
    let compact = content.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(compact.contains("q 0 0 1 1 re W n"), "clip to the original rectangle missing: {compact}");
}

#[test]
fn rotated_separation_bitmap_keeps_paper_in_its_corners() {
    let input = tmp("rot_sep.pdf");
    let mut doc = Document::with_version("1.6");
    let side = 600;
    let tint = doc.add_object(Stream::new(
        dictionary! { "FunctionType" => 4, "Domain" => vec![0.into(), 1.into()], "Range" => vec![0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into(), 0.into(), 1.into()] },
        b"{ dup 0.8 mul exch dup 0.3 mul exch pop 0 0 }".to_vec(),
    ));
    let sep: Object = vec![Object::Name(b"Separation".to_vec()), Object::Name(b"PANTONE 485 C".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), tint.into()].into();
    // Separation: sample 1 = full tint (ink), sample 0 = paper
    let im = image(&mut doc, side, sep, pack(side, side, 1, |x, y| art(x, y, side)));
    let content = format!("q {} /Im0 Do Q", turned(72.0, 120.0, 110.0));
    one_page(&input, &mut doc, &content, dictionary! { "Im0" => im }, Dictionary::new());
    let (sum, out) = run_job("rot_sep", &input, &settings());
    assert_eq!((sum.resampled, sum.verified_pages), (1, 1), "{sum:?}");
    let imgs = page_images(&out);
    assert_eq!(imgs.len(), 1);
    let (st, cs) = &imgs[0];
    assert_eq!(cs.as_ref().map(|c| c.name.as_str()), Some("Separation"));
    let bm = extract::bitmap(&out, st, cs.as_ref(), false).unwrap();
    assert_eq!(bm.photometric, 0, "sample 0 is paper in a Separation");
    // the new upright canvas is larger than the turned image: its corners are padding = paper
    let (w, h) = (bm.width - 1, bm.height - 1);
    for (x, y) in [(0, 0), (w, 0), (0, h), (w, h)] {
        assert!(!ink_at(&bm, x, y), "spot ink in the padding corner ({x}, {y})");
    }
}

#[test]
fn clipped_image_partly_in_the_bleed_is_kept() {
    let input = tmp("bleed_clip.pdf");
    let mut doc = Document::with_version("1.6");
    let side = 600;
    let im = image(&mut doc, side, "DeviceGray".into(), pack(side, side, 0, |x, y| art(x, y, side)));
    // x −62..10 with the trim from x 10 (≈ all in the bleed); the clip shows x 0..12, 2 pt inside
    let content = "q 0 100 12 72 re W n 72 0 0 72 -60 100 cm /Im0 Do Q";
    one_page(&input, &mut doc, content, dictionary! { "Im0" => im }, Dictionary::new());
    let (sum, out) = run_job("bleed_clip", &input, &settings());
    assert_eq!(sum.removed, 0, "printed part inside the trim would be lost: {sum:?}");
    assert_eq!(sum.resampled, 1, "{sum:?}");
    assert!(page_content(&out).contains(" Do"));
}

#[test]
fn user_unit_page_is_resampled_to_the_real_printer_resolution() {
    let input = tmp("user_unit.pdf");
    let mut doc = Document::with_version("1.6");
    let side = 600;
    let im = image(&mut doc, side, "DeviceGray".into(), pack(side, side, 0, |x, y| art(x, y, side)));
    // 36 units × UserUnit 2 = 1 inch: 600 dpi (it would read as 1200 dpi ignoring UserUnit)
    let content = "q 36 0 0 36 50 50 cm /Im0 Do Q";
    one_page(&input, &mut doc, content, dictionary! { "Im0" => im }, dictionary! { "UserUnit" => 2 });
    let s = settings();
    let (sum, out) = run_job("user_unit", &input, &s);
    assert_eq!((sum.resampled, sum.verified_pages), (1, 1), "{sum:?}");
    let imgs = page_images(&out);
    let w = imgs[0].0.dict.get(b"Width").unwrap().as_i64().unwrap();
    assert_eq!(w, 1200, "1 inch at 1200 dpi");
    // the output is at the printer resolution: nothing left to do
    let r = scan(&out, &ScanOptions::from_settings(&s), |_, _| {}).unwrap();
    assert!(r.images.is_empty() && r.already_ok == 1, "{:?}", r.images.iter().map(|i| (i.res_x, i.resize_w)).collect::<Vec<_>>());
}

#[test]
fn group3_bitmap_without_eol_is_resampled() {
    use jbj_lib::imaging::g3;
    let input = tmp("g3.pdf");
    let mut doc = Document::with_version("1.6");
    let side = 600usize;
    // bit 0 = black, as CCITT with BlackIs1 false
    let bm = Bitmap { width: side as u32, height: side as u32, photometric: 1, data: pack(side, side, 0, |x, y| art(x, y, side)) };
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64, "BitsPerComponent" => 1,
                      "ColorSpace" => "DeviceGray", "Filter" => "CCITTFaxDecode",
                      "DecodeParms" => dictionary! { "K" => 0, "Columns" => side as i64, "Rows" => side as i64 } },
        g3::encode_bitmap(&bm),
    ));
    one_page(&input, &mut doc, "q 72 0 0 72 100 100 cm /Im0 Do Q", dictionary! { "Im0" => im }, Dictionary::new());
    // the analysis reads it as a 1-bit image to resample, not as damaged or unsupported
    let r = scan(&load(&input).unwrap(), &ScanOptions::from_settings(&settings()), |_, _| {}).unwrap();
    assert_eq!(r.images.len(), 1);
    assert_eq!(r.images[0].unsupported, None);
    let (sum, out) = run_job("g3", &input, &settings());
    assert_eq!((sum.resampled, sum.verified_pages, sum.left_unsupported), (1, 1, 0), "{sum:?}");
    let w = page_images(&out)[0].0.dict.get(b"Width").unwrap().as_i64().unwrap();
    assert_eq!(w, 1200);
}

#[test]
fn device_gray_keeps_a_coloured_palette_and_converts_black_on_white() {
    let side = 600usize;
    for (label, lookup, to_gray) in [("yellow", vec![255u8, 230, 0, 0, 0, 0], false), ("white", vec![255u8, 255, 255, 0, 0, 0], true)] {
        let input = tmp(&format!("palette_{label}.pdf"));
        let mut doc = Document::with_version("1.6");
        let cs: Object = vec![Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceRGB".to_vec()), 1.into(), Object::String(lookup, lopdf::StringFormat::Hexadecimal)].into();
        // index 1 = black ink, index 0 = background
        let im = image(&mut doc, side, cs, pack(side, side, 1, |x, y| art(x, y, side)));
        one_page(&input, &mut doc, "q 72 0 0 72 100 100 cm /Im0 Do Q", dictionary! { "Im0" => im }, Dictionary::new());
        let s = Settings { device_gray: true, ..settings() };
        let (sum, out) = run_job(&format!("palette_{label}"), &input, &s);
        assert_eq!((sum.resampled, sum.verified_pages), (1, 1), "{label}: {sum:?}");
        let imgs = page_images(&out);
        let name = imgs[0].1.as_ref().map(|c| c.name.clone());
        if to_gray {
            assert_eq!(name.as_deref(), Some("DeviceGray"), "{label}");
        } else {
            assert_eq!(name.as_deref(), Some("Indexed"), "{label}: the yellow background must stay yellow");
        }
    }
}

#[test]
fn black_options_touch_only_masks_printed_in_black() {
    let input = tmp("coloured_masks.pdf");
    let mut doc = Document::with_version("1.6");
    let side = 600usize;
    // solid block (holes need large solid areas) + line art; stencil: sample 0 paints
    let ink = |x: usize, y: usize| (100..500).contains(&x) && (100..500).contains(&y) || art(x, y, side);
    let tint = doc.add_object(Stream::new(
        dictionary! { "FunctionType" => 2, "Domain" => vec![0.into(), 1.into()], "C0" => vec![0.into(), 0.into(), 0.into(), 0.into()], "C1" => vec![0.into(), 1.into(), 0.into(), 0.into()], "N" => 1 },
        Vec::new(),
    ));
    let spot: Object = vec![Object::Name(b"Separation".to_vec()), Object::Name(b"PANTONE 485 C".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), tint.into()].into();
    let palette: Object = vec![Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceRGB".to_vec()), 1.into(), Object::String(vec![255, 255, 255, 0, 90, 200], lopdf::StringFormat::Hexadecimal)].into();
    let fills = [
        ("Cmyk", "0 1 1 0 k"),
        ("Spot", "/Cs1 cs 1 scn"),
        ("Pal", "/Cs2 cs 1 sc"),
        ("Rich", "0.6 0.4 0.4 1 k"),
        ("Tint", "0 0 0 0.9 k"),
        ("Black", "0 0 0 1 k"),
    ];
    let mut xo = Dictionary::new();
    let mut content = String::new();
    for (i, (name, fill)) in fills.iter().enumerate() {
        let id = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => side as i64, "Height" => side as i64, "ImageMask" => true },
            pack(side, side, 0, ink),
        ));
        xo.set(*name, id);
        let (x, y) = (20 + (i % 3) * 90, 40 + (i / 3) * 110);
        content.push_str(&format!("q {fill} 72 0 0 72 {x} {y} cm /{name} Do Q "));
    }
    let pages = doc.new_object_id();
    let c = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => xo, "ColorSpace" => dictionary! { "Cs1" => spot, "Cs2" => palette } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let s = Settings { device_gray: true, lighten_solid_blacks: true, rewrite_black: true, mask_black_level: 0.85, ..settings() };
    let (sum, out) = run_job("coloured_masks", &input, &s);
    assert_eq!(sum.resampled, 6, "{sum:?}");
    // only the black mask gets holes and DeviceGray (K value inside its gray)
    assert_eq!((sum.lightened, sum.device_gray), (1, 1), "{sum:?}");
    let content = page_content(&out);
    let compact = content.split_whitespace().collect::<Vec<_>>().join(" ");
    for (name, fill) in fills.iter().take(5) {
        // the coloured draws keep their fill and get no new colour operator before the image
        let at = compact.find(fill).unwrap_or_else(|| panic!("{name}: fill {fill} lost: {compact}"));
        let next_do = compact[at..].find(" Do").unwrap() + at;
        let between = &compact[at + fill.len()..next_do];
        assert!(!between.contains(" g ") && !between.contains(" k "), "{name}: colour changed: {between}");
    }
    // the black one: DeviceGray at K 85 % (gray 0.15)
    let at = compact.find(" g /JBJ_Black_1 Do").unwrap_or_else(|| panic!("black mask not in DeviceGray: {compact}"));
    let gray: f64 = compact[..at].rsplit(' ').next().unwrap().parse().unwrap();
    assert!((gray - 0.15).abs() < 1e-4, "{gray}");
}

