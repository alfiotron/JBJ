//! Whole job on a generated PDF: images resampled to the printer resolution, the bleed strip
//! removed, Debug files written, cancel and "same file" refused, input never touched.

use jbj_lib::job::{run, JobError, JobInput};
use jbj_lib::log::Log;
use jbj_lib::pdf::scan::{load, scan, ScanOptions};
use jbj_lib::settings::{Printer, Settings};
use lopdf::{dictionary, Dictionary, Document, Object, Stream};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("jbj-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

/// 2 pages: a 1-bit 1200 dpi image in a form (+ the same form drawn twice) and a stencil mask;
/// page 2 has a strip in the bleed.
fn sample(path: &PathBuf) {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let dots = |w: usize, h: usize| -> Vec<u8> {
        let row = w.div_ceil(8);
        let mut d = vec![0xFFu8; row * h];
        for y in 0..h {
            for x in 0..w {
                if (x / 6 + y / 6) % 2 == 0 {
                    d[y * row + x / 8] &= !(0x80 >> (x % 8));
                }
            }
        }
        d
    };
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        dots(600, 600),
    ));
    let form = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
                      "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } } },
        b"q 36 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
    ));
    let mask = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 300, "Height" => 300, "ImageMask" => true },
        dots(300, 300),
    ));
    let strip = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 40, "Height" => 400, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        dots(40, 400),
    ));
    let mk_page = |doc: &mut Document, content: &str, xo: Dictionary| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "TrimBox" => vec![10.into(), 10.into(), 290.into(), 290.into()],
            "Resources" => dictionary! { "XObject" => xo },
        })
    };
    let p1 = mk_page(&mut doc, "q 1 0 0 1 50 50 cm /Fm Do Q q 1 0 0 1 150 150 cm /Fm Do Q q 0 g 36 0 0 36 100 200 cm /Mk Do Q", dictionary! { "Fm" => form, "Mk" => mask });
    let p2 = mk_page(&mut doc, "q 9 0 0 90 0 100 cm /St Do Q", dictionary! { "St" => strip });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(path).unwrap();
}

fn settings(debug: bool) -> Settings {
    Settings {
        printers: vec![Printer { name: "Indigo".into(), x: 812.8, y: 812.8 }],
        selected_printer: 0,
        // the sample has a strip in the bleed (removal is off by default)
        enable_remove_strips: true,
        debug,
        ..Settings::default()
    }
}

#[test]
fn processes_removes_and_reanalyses_clean() {
    let input = tmp("in.pdf");
    let output = tmp("Processed_in.pdf");
    sample(&input);
    let before = std::fs::read(&input).unwrap();
    let mut s = settings(true);
    // risk maps exist only with the 16-bit engine (JBJ area coverage, the default, has none)
    s.algorithm = "mitchell".into();
    let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 2, "form image once + mask");
    assert_eq!(sum.shared, 1, "second draw of the same form");
    assert_eq!(sum.removed, 1);
    assert_eq!(std::fs::read(&input).unwrap(), before, "input untouched");

    // debug folder with input/output TIFFs and risk maps
    let dbg = PathBuf::from(sum.debug_dir.unwrap());
    let names: Vec<String> = std::fs::read_dir(&dbg).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n.ends_with("_input.tiff")), "{names:?}");
    assert!(names.iter().any(|n| n.ends_with(".blur_risk.tif")), "{names:?}");

    // re-analysis of the output: everything at the printer resolution, strip gone
    let doc = load(&output).unwrap();
    let mut o = ScanOptions::from_settings(&s);
    o.remove_outside_trim = true;
    let r = scan(&doc, &o, |_, _| {}).unwrap();
    assert_eq!(r.images_seen, 3, "2 form draws + mask, strip removed");
    assert!(r.images.is_empty(), "nothing left to do: {:?}", r.images.iter().map(|i| (&i.object_name, i.res_x)).collect::<Vec<_>>());
    assert_eq!(r.already_ok, 3);
}

#[test]
fn refuses_same_file_and_honours_cancel() {
    let input = tmp("same.pdf");
    sample(&input);
    let s = settings(false);
    let e = run(JobInput { input: input.clone(), output: input.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {});
    assert!(matches!(e, Err(JobError::Failed("sameFile", _))));
    let out = tmp("cancelled.pdf");
    let e = run(JobInput { input, output: out.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(true), &Log::none(), &|_| {});
    assert!(matches!(e, Err(JobError::Cancelled)));
    assert!(!out.exists(), "no output after cancel");
}

/// Step 6: solid-black lightening, mask black level and DeviceGray.
#[test]
fn lightening_and_device_gray() {
    use jbj_lib::pdf::extract;
    let input = tmp("blacks.pdf");
    let output = tmp("Processed_blacks.pdf");
    // page 300×300 pt; images placed at exactly 812.8 dpi (no resize needed)
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let side = 1626usize; // 2 in at 812.8 dpi = 1625.6 → 1626 px gives 813 dpi: resize is skipped only at exact dpi,
    let _ = side; // so place it with a matrix that makes it exactly 812.8 dpi instead:
    let px = 1000usize;
    let pt = px as f64 / 812.8 * 72.0;
    let row = px.div_ceil(8);
    // solid black square (bit 0 = black, DeviceGray)
    let solid = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => px as i64, "Height" => px as i64, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        vec![0u8; row * px],
    ));
    // stencil, painted with CMYK black
    let mut mk = vec![0xFFu8; row * px];
    for y in 0..px / 2 {
        for b in 0..row / 2 {
            mk[y * row + b] = 0x00;
        }
    }
    let mask = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => px as i64, "Height" => px as i64, "ImageMask" => true }, mk));
    // indexed [white, black]
    let idx = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => px as i64, "Height" => px as i64, "BitsPerComponent" => 1,
                      "ColorSpace" => vec![Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), 1.into(),
                                           Object::String(vec![0, 0, 0, 0, 0, 0, 0, 255], lopdf::StringFormat::Hexadecimal)] },
        vec![0x0Fu8; row * px],
    ));
    let content = format!("q {pt} 0 0 {pt} 20 20 cm /So Do Q q 0 0 0 1 k {pt} 0 0 {pt} 160 20 cm /Mk Do Q q {pt} 0 0 {pt} 20 160 cm /Ix Do Q");
    let c = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "So" => solid, "Mk" => mask, "Ix" => idx } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.lighten_solid_blacks = true;
    s.black_coverage = 0.85;
    s.mask_black_level = 0.7;
    s.rewrite_black = true;
    s.device_gray = true;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 0, "all images already at 812.8 dpi");
    assert!(sum.lightened >= 2, "solid and indexed images get holes: {sum:?}");
    assert!(sum.device_gray >= 2, "{sum:?}");

    let out = lopdf::Document::load(&output).unwrap();
    let page_id = *out.get_pages().get(&1).unwrap();
    let text = String::from_utf8(out.get_page_content(page_id)).unwrap();
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    // stencil: CMYK black → DeviceGray 30 % (black level 70 %) just around its draw
    assert!(compact.contains("0.3 g"), "{compact}");
    let (res, _) = out.get_page_resources(page_id).unwrap();
    let xo = res.unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let mut grays = 0;
    let mut holes_seen = false;
    for (_, v) in xo.iter() {
        let st = out.get_object(v.as_reference().unwrap()).unwrap().as_stream().unwrap();
        if st.dict.get(b"ImageMask").ok().and_then(|o| o.as_bool().ok()) == Some(true) {
            continue;
        }
        assert_eq!(st.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceGray");
        grays += 1;
        // holes and K ink work together: K 70 % in DeviceGray is gray 0.3 (inverted scale)
        let decode: Vec<f32> = st.dict.get(b"Decode").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect();
        assert!(decode.iter().any(|v| (v - 0.3).abs() < 1e-4), "{decode:?}");
        let bm = extract::bitmap(&out, st, None, false).unwrap();
        let black = bm.count_black() as f64 / (bm.width as f64 * bm.height as f64);
        if black < 0.95 {
            holes_seen = true;
        }
    }
    assert_eq!(grays, 2);
    assert!(holes_seen, "solid black got lighter");
}

/// Copydot as the algorithm: same job, images at the printer resolution afterwards.
#[test]
fn copydot_job_reanalyses_clean() {
    let input = tmp("cd_in.pdf");
    let output = tmp("Processed_cd_in.pdf");
    sample(&input);
    let mut s = settings(false);
    s.algorithm = "copydot".into();
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 2);
    let doc = load(&output).unwrap();
    let mut o = ScanOptions::from_settings(&s);
    o.remove_outside_trim = true;
    let r = scan(&doc, &o, |_, _| {}).unwrap();
    assert!(r.images.is_empty(), "nothing left to do");
    assert_eq!(r.already_ok, 3);
}

/// "Valore del nero" works on its own: the stencil fill is rewritten (black 70 % → 0.3 g),
/// with "lighten solid blacks" off no blue-noise holes are made.
#[test]
fn black_level_without_lightening() {
    let input = tmp("lvl_in.pdf");
    let output = tmp("Processed_lvl_in.pdf");
    sample(&input);
    let mut s = settings(false);
    s.lighten_solid_blacks = false;
    s.mask_black_level = 0.7;
    s.rewrite_black = true;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.lightened, 0, "no holes without the switch: {sum:?}");
    assert!(sum.recolored >= 1, "{sum:?}");
    let out = lopdf::Document::load(&output).unwrap();
    let page_id = *out.get_pages().get(&1).unwrap();
    let text = String::from_utf8(out.get_page_content(page_id)).unwrap();
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(compact.contains("0.3 g"), "{compact}");
}

/// A source written with object streams keeps them, and the result still loads and re-scans:
/// the resampled images are at the printer resolution and the bleed strip is gone.
#[test]
fn object_stream_source_is_saved_with_object_streams() {
    let classic = tmp("classic.pdf");
    sample(&classic);
    let input = tmp("modern.pdf");
    let mut doc = Document::load(&classic).unwrap();
    doc.save_modern(&mut std::fs::File::create(&input).unwrap()).unwrap();
    let output = tmp("Processed_modern.pdf");
    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert!(summary.resampled > 0 && summary.removed == 1, "{summary:?}");
    let bytes = std::fs::read(&output).unwrap();
    assert!(bytes.windows(7).any(|w| w == b"/ObjStm"), "object streams kept");
    let again = load(&output).unwrap();
    let r = scan(&again, &ScanOptions::from_settings(&settings(false)), |_, _| {}).unwrap();
    assert_eq!((r.counts.resize, r.counts.remove), (0, 0));
}

#[test]
fn modern_save_keeps_info_id_and_declares_pdf_1_5() {
    let classic = tmp("classic_info.pdf");
    sample(&classic);
    let mut doc = Document::load(&classic).unwrap();
    let info = doc.add_object(dictionary! { "Title" => Object::string_literal("Prova"), "Producer" => Object::string_literal("InDesign") });
    doc.trailer.set("Info", info);
    let id = Object::Array(vec![Object::String(b"0123456789abcdef".to_vec(), lopdf::StringFormat::Hexadecimal), Object::String(b"fedcba9876543210".to_vec(), lopdf::StringFormat::Hexadecimal)]);
    doc.trailer.set("ID", id.clone());
    let input = tmp("modern_info.pdf");
    doc.save_modern(&mut std::fs::File::create(&input).unwrap()).unwrap();
    // a producer that declares 1.4 in the header while using xref/object streams
    let mut bytes = std::fs::read(&input).unwrap();
    bytes[5..8].copy_from_slice(b"1.4");
    std::fs::write(&input, &bytes).unwrap();

    let output = tmp("Processed_modern_info.pdf");
    run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    let out = std::fs::read(&output).unwrap();
    assert!(out.starts_with(b"%PDF-1.5") || out.starts_with(b"%PDF-1.6") || out.starts_with(b"%PDF-1.7"), "{:?}", String::from_utf8_lossy(&out[..8]));
    let again = Document::load(&output).unwrap();
    assert_eq!(again.get_pages().len(), 2);
    assert_eq!(again.trailer.get(b"ID").unwrap(), &id);
    let info = again.trailer.get(b"Info").and_then(|o| again.dereference(o)).unwrap().1.as_dict().unwrap();
    assert_eq!(info.get(b"Title").unwrap().as_str().unwrap(), b"Prova");
}

/// Both pages inherit /Resources from the /Pages node; page 1 draws the bitmap (replaced),
/// page 2 draws nothing. After the job no page inherits any more, so the old bitmap must go.
fn inherited(path: &PathBuf, second_page_draws: bool) -> lopdf::ObjectId {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let row = 75usize;
    let mut data = vec![0xFFu8; row * 600];
    for y in 0..600 {
        for x in 0..600 {
            if (x / 6 + y / 6) % 2 == 0 {
                data[y * row + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        data,
    ));
    let mk = |doc: &mut Document, content: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q");
    let p2 = mk(&mut doc, if second_page_draws { "q 36 0 0 36 50 50 cm /Im0 Do Q 0 0 m" } else { "0 0 10 10 re f" });
    doc.objects.insert(pages, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(path).unwrap();
    im
}

fn has_image_600(doc: &Document) -> bool {
    doc.objects.values().any(|o| o.as_stream().map(|s| s.dict.get(b"Width").and_then(|w| w.as_i64()).ok() == Some(600)).unwrap_or(false))
}

#[test]
fn replaced_bitmap_in_inherited_resources_is_dropped() {
    let input = tmp("inherited.pdf");
    inherited(&input, false);
    let output = tmp("Processed_inherited.pdf");
    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
    // page 2 never drew it and still renders: its content is untouched
    let pages: Vec<_> = out.get_pages().into_values().collect();
    // (get_page_content ends every stream with a newline)
    assert_eq!(out.get_page_content(pages[1]).trim_ascii_end(), b"0 0 10 10 re f");
}

#[test]
fn inherited_resources_still_used_are_kept() {
    // both pages draw the image: both are rewritten, so the old one goes as well, and every
    // page has resources that name what it draws
    let input = tmp("inherited2.pdf");
    inherited(&input, true);
    let output = tmp("Processed_inherited2.pdf");
    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert!(summary.resampled >= 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    for page in out.get_pages().into_values() {
        let content = out.get_page_content(page);
        let (res, ids) = out.get_page_resources(page).unwrap();
        let res = res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok())).expect("resources");
        let xo = out.dereference(res.get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
        for name in jbj_lib::pdf::write::drawn_names(&content) {
            assert!(xo.has(name.as_bytes()), "{name} drawn but not in resources");
        }
    }
    let r = scan(&load(&output).unwrap(), &ScanOptions::from_settings(&settings(false)), |_, _| {}).unwrap();
    assert_eq!(r.counts.resize, 0);
}

fn checker_600() -> Stream {
    let row = 75usize;
    let mut data = vec![0xFFu8; row * 600];
    for y in 0..600 {
        for x in 0..600 {
            if (x / 6 + y / 6) % 2 == 0 {
                data[y * row + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" }, data)
}

/// Inherited resources with a Type 3 font that has no /Resources: its glyph draws /Im0 from
/// the page resources. Page 1 draws /Im0 directly (replaced), page 2 only shows text. Page 2
/// is untouched and its glyph must still find the original image.
#[test]
fn type3_glyph_keeps_inherited_image() {
    let input = tmp("type3.pdf");
    let output = tmp("Processed_type3.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let glyph = doc.add_object(Stream::new(Dictionary::new(), b"1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm /Im0 Do Q".to_vec()));
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type3",
        "FontBBox" => vec![0.into(), 0.into(), 1000.into(), 1000.into()],
        "FontMatrix" => vec![0.001.into(), 0.into(), 0.into(), 0.001.into(), 0.into(), 0.into()],
        "CharProcs" => dictionary! { "a" => glyph },
        "Encoding" => dictionary! { "Type" => "Encoding", "Differences" => vec![97.into(), Object::Name(b"a".to_vec())] },
        "FirstChar" => 97, "LastChar" => 97, "Widths" => vec![1000.into()],
    });
    let mk = |doc: &mut Document, content: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q");
    let p2 = mk(&mut doc, "BT /F1 36 Tf 100 100 Td (a) Tj ET");
    doc.objects.insert(pages, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im }, "Font" => dictionary! { "F1" => font } },
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert!(summary.resampled >= 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert_eq!(out.get_page_content(pages[1]).trim_ascii_end(), b"BT /F1 36 Tf 100 100 Td (a) Tj ET");
    let (res, ids) = out.get_page_resources(pages[1]).unwrap();
    let res = res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok())).expect("page 2 resources");
    let xo = out.dereference(res.get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
    let im0 = out.dereference(xo.get(b"Im0").expect("Im0 still available to the glyph")).unwrap().1.as_stream().unwrap();
    assert_eq!(im0.dict.get(b"Width").unwrap().as_i64().unwrap(), 600, "original image, untouched");
}

/// Two pages point to the same indirect /Resources dictionary; only page 1 draws the bitmap
/// (replaced). Page 2 keeps the shared dictionary, which must stop naming the old bitmap so
/// that it is not saved.
#[test]
fn replaced_bitmap_in_shared_explicit_resources_is_dropped() {
    let input = tmp("shared_res.pdf");
    let output = tmp("Processed_shared_res.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let res = doc.add_object(dictionary! { "XObject" => dictionary! { "Im0" => im } });
    let mk = |doc: &mut Document, content: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "Resources" => res, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q");
    let p2 = mk(&mut doc, "0 0 10 10 re f");
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert_eq!(out.get_page_content(pages[1]).trim_ascii_end(), b"0 0 10 10 re f");
}

/// Same page: `/Im0` is drawn directly (replaced) and also by a Type 3 glyph without
/// /Resources, which takes `/Im0` from the page resources. The name must stay there,
/// still pointing to the original image.
#[test]
fn type3_glyph_on_same_page_keeps_image() {
    let input = tmp("type3_same.pdf");
    let output = tmp("Processed_type3_same.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let glyph = doc.add_object(Stream::new(Dictionary::new(), b"1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm /Im0 Do Q".to_vec()));
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type3",
        "FontBBox" => vec![0.into(), 0.into(), 1000.into(), 1000.into()],
        "FontMatrix" => vec![0.001.into(), 0.into(), 0.into(), 0.001.into(), 0.into(), 0.into()],
        "CharProcs" => dictionary! { "a" => glyph },
        "Encoding" => dictionary! { "Type" => "Encoding", "Differences" => vec![97.into(), Object::Name(b"a".to_vec())] },
        "FirstChar" => 97, "LastChar" => 97, "Widths" => vec![1000.into()],
    });
    let c = doc.add_object(Stream::new(Dictionary::new(), b"q 36 0 0 36 100 100 cm /Im0 Do Q BT /F1 36 Tf 150 150 Td (a) Tj ET".to_vec()));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im }, "Font" => dictionary! { "F1" => font } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let page = out.get_pages().into_values().next().unwrap();
    let content = out.get_page_content(page);
    assert!(!jbj_lib::pdf::write::drawn_names(&content).contains("Im0"), "direct draw replaced");
    let (res, ids) = out.get_page_resources(page).unwrap();
    let res = res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok())).expect("resources");
    let xo = out.dereference(res.get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
    let im0 = out.dereference(xo.get(b"Im0").expect("Im0 still available to the glyph")).unwrap().1.as_stream().unwrap();
    assert_eq!(im0.dict.get(b"Width").unwrap().as_i64().unwrap(), 600, "original image, untouched");
}

/// Two pages with distinct direct /Resources dictionaries naming the same bitmap; only page 1
/// draws it (replaced). Page 2 must stop naming it, so the old samples are not saved.
#[test]
fn replaced_bitmap_in_direct_resources_of_other_page_is_dropped() {
    let input = tmp("direct_res.pdf");
    let output = tmp("Processed_direct_res.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let mk = |doc: &mut Document, content: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q");
    let p2 = mk(&mut doc, "0 0 10 10 re f");
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert_eq!(out.get_page_content(pages[1]).trim_ascii_end(), b"0 0 10 10 re f");
}

/// Inherited resources hold a form with its own /Resources, which nests a form without any:
/// that one draws `/Im0` from the page resources. Page 1 draws `/Im0` directly (replaced),
/// page 2 draws only the outer form. Page 2 must still reach `/Im0` through it.
#[test]
fn nested_form_without_resources_keeps_inherited_image() {
    let input = tmp("nested_form.pdf");
    let output = tmp("Processed_nested_form.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let bbox = || vec![0.into(), 0.into(), 300.into(), 300.into()];
    let inner = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => bbox() }, b"q 36 0 0 36 100 100 cm /Im0 Do Q".to_vec()));
    let outer = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => bbox(), "Resources" => dictionary! { "XObject" => dictionary! { "Fi" => inner } } },
        b"/Fi Do".to_vec(),
    ));
    let mk = |doc: &mut Document, content: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q");
    let p2 = mk(&mut doc, "/Fo Do");
    doc.objects.insert(pages, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im, "Fo" => outer } },
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    // the inner form draws /Im0 from its own resources (if it was rewritten) or else from
    // the resources of page 2: one of them must still name an image
    let xobjects = |d: &Dictionary| d.get(b"XObject").ok().and_then(|o| out.dereference(o).ok()).and_then(|(_, o)| o.as_dict().ok()).cloned();
    let (res, ids) = out.get_page_resources(pages[1]).unwrap();
    let page_xo = xobjects(res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok())).expect("page 2 resources")).unwrap();
    let fo = out.dereference(page_xo.get(b"Fo").unwrap()).unwrap().1.as_stream().unwrap();
    let fo_xo = xobjects(out.dereference(fo.dict.get(b"Resources").unwrap()).unwrap().1.as_dict().unwrap()).unwrap();
    let fi = out.dereference(fo_xo.get(b"Fi").unwrap()).unwrap().1.as_stream().unwrap();
    let fi_content = fi.decompressed_content().unwrap_or_else(|_| fi.content.clone());
    let fi_xo = fi.dict.get(b"Resources").ok().and_then(|r| out.dereference(r).ok()).and_then(|(_, r)| r.as_dict().ok()).and_then(xobjects);
    for name in jbj_lib::pdf::write::drawn_names(&fi_content) {
        let found = fi_xo.as_ref().and_then(|x| x.get(name.as_bytes()).ok()).or_else(|| page_xo.get(name.as_bytes()).ok());
        let s = out.dereference(found.unwrap_or_else(|| panic!("{name} drawn by the nested form but gone"))).unwrap().1;
        assert!(s.as_stream().is_ok(), "{name} resolves to an image");
    }
}

/// Page 2 draws a form without /Resources whose `/Subtype` is an indirect object: the form
/// draws `/Im0` from the inherited resources. Page 1 draws `/Im0` directly (replaced). The
/// form must still be followed, so page 2 keeps an image under every name the form draws.
#[test]
fn form_with_indirect_subtype_keeps_inherited_image() {
    let input = tmp("indirect_subtype_form.pdf");
    let output = tmp("Processed_indirect_subtype_form.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let subtype = doc.add_object(Object::Name(b"Form".to_vec()));
    let form = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => subtype, "BBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] },
        b"q 36 0 0 36 100 100 cm /Im0 Do Q".to_vec(),
    ));
    let res = dictionary! { "XObject" => dictionary! { "Im0" => im, "Fo" => form } };
    two_pages_inheriting(&input, &mut doc, pages, res, "/Fo Do");

    run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    let xobjects = |d: &Dictionary| d.get(b"XObject").ok().and_then(|o| out.dereference(o).ok()).and_then(|(_, o)| o.as_dict().ok()).cloned();
    let (res, ids) = out.get_page_resources(pages[1]).unwrap();
    let page_xo = xobjects(res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok())).expect("page 2 resources")).unwrap();
    let fo = out.dereference(page_xo.get(b"Fo").unwrap()).unwrap().1.as_stream().unwrap();
    let fo_content = fo.decompressed_content().unwrap_or_else(|_| fo.content.clone());
    let fo_xo = fo.dict.get(b"Resources").ok().and_then(|r| out.dereference(r).ok()).and_then(|(_, r)| r.as_dict().ok()).and_then(xobjects);
    let names = jbj_lib::pdf::write::drawn_names(&fo_content);
    assert!(!names.is_empty(), "the form still draws an image");
    for name in names {
        let found = fo_xo.as_ref().and_then(|x| x.get(name.as_bytes()).ok()).or_else(|| page_xo.get(name.as_bytes()).ok());
        let s = out.dereference(found.unwrap_or_else(|| panic!("{name} drawn by the form but gone"))).unwrap().1;
        assert!(s.as_stream().is_ok(), "{name} resolves to an image");
    }
}

/// As `type3_glyph_keeps_inherited_image`, with the font's `/Subtype /Type3` stored as an
/// indirect object: the glyph must still be followed.
#[test]
fn type3_font_with_indirect_subtype_keeps_inherited_image() {
    let input = tmp("indirect_subtype_type3.pdf");
    let output = tmp("Processed_indirect_subtype_type3.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let font = type3_font(&mut doc, b"1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm /Im0 Do Q");
    let subtype = doc.add_object(Object::Name(b"Type3".to_vec()));
    doc.get_dictionary_mut(font).unwrap().set("Subtype", subtype);
    let res = dictionary! { "XObject" => dictionary! { "Im0" => im }, "Font" => dictionary! { "F1" => font } };
    two_pages_inheriting(&input, &mut doc, pages, res, "BT /F1 36 Tf 100 100 Td (a) Tj ET");

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    let (res, ids) = out.get_page_resources(pages[1]).unwrap();
    let res = res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok())).expect("page 2 resources");
    let xo = out.dereference(res.get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
    let im0 = out.dereference(xo.get(b"Im0").expect("Im0 still available to the glyph")).unwrap().1.as_stream().unwrap();
    assert_eq!(im0.dict.get(b"Width").unwrap().as_i64().unwrap(), 600, "original image, untouched");
}

fn type3_font(doc: &mut Document, glyph: &[u8]) -> lopdf::ObjectId {
    let glyph = doc.add_object(Stream::new(Dictionary::new(), glyph.to_vec()));
    doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type3",
        "FontBBox" => vec![0.into(), 0.into(), 1000.into(), 1000.into()],
        "FontMatrix" => vec![0.001.into(), 0.into(), 0.into(), 0.001.into(), 0.into(), 0.into()],
        "CharProcs" => dictionary! { "a" => glyph },
        "Encoding" => dictionary! { "Type" => "Encoding", "Differences" => vec![97.into(), Object::Name(b"a".to_vec())] },
        "FirstChar" => 97, "LastChar" => 97, "Widths" => vec![1000.into()],
    })
}

/// Two pages inheriting `res`; page 1 draws `/Im0` directly, page 2 shows `p2`.
fn two_pages_inheriting(path: &PathBuf, doc: &mut Document, pages: lopdf::ObjectId, res: Dictionary, p2: &str) {
    let mk = |doc: &mut Document, content: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] })
    };
    let p1 = mk(doc, "q 36 0 0 36 100 100 cm /Im0 Do Q");
    let p2 = mk(doc, p2);
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2, "Resources" => res }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(path).unwrap();
}

/// The Type 3 font (no /Resources) is not in /Font: page 2 selects it with `gs` through the
/// `/Font` entry of an /ExtGState. Its glyph draws `/Im0` from the page resources, so the
/// original image must stay reachable from page 2.
#[test]
fn type3_font_selected_by_gs_keeps_inherited_image() {
    let input = tmp("type3_gs.pdf");
    let output = tmp("Processed_type3_gs.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let font = type3_font(&mut doc, b"1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm /Im0 Do Q");
    let res = dictionary! {
        "XObject" => dictionary! { "Im0" => im },
        "ExtGState" => dictionary! { "GS1" => dictionary! { "Type" => "ExtGState", "Font" => vec![font.into(), 36.into()] } },
    };
    two_pages_inheriting(&input, &mut doc, pages, res, "BT /GS1 gs 100 100 Td (a) Tj ET");

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert_eq!(out.get_page_content(pages[1]).trim_ascii_end(), b"BT /GS1 gs 100 100 Td (a) Tj ET");
    let (res, ids) = out.get_page_resources(pages[1]).unwrap();
    let res = res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok())).expect("page 2 resources");
    let xo = out.dereference(res.get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
    let im0 = out.dereference(xo.get(b"Im0").expect("Im0 still available to the glyph")).unwrap().1.as_stream().unwrap();
    assert_eq!(im0.dict.get(b"Width").unwrap().as_i64().unwrap(), 600, "original image, untouched");
}

/// A Type 3 font without /Resources whose glyph draws no image does not keep the replaced
/// bitmap alive: its samples are not saved.
#[test]
fn type3_glyph_without_images_does_not_keep_replaced_bitmap() {
    let input = tmp("type3_plain.pdf");
    let output = tmp("Processed_type3_plain.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let font = type3_font(&mut doc, b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f");
    let res = dictionary! { "XObject" => dictionary! { "Im0" => im }, "Font" => dictionary! { "F1" => font } };
    two_pages_inheriting(&input, &mut doc, pages, res, "BT /F1 36 Tf 100 100 Td (a) Tj ET");

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert_eq!(out.get_page_content(pages[1]).trim_ascii_end(), b"BT /F1 36 Tf 100 100 Td (a) Tj ET");
}

/// A source with object streams and no image to change: the output is not bigger (no stale
/// object-stream containers saved next to the new ones).
#[test]
fn object_stream_source_without_changes_does_not_grow() {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let mut kids = Vec::new();
    for i in 0..20 {
        let c = doc.add_object(Stream::new(Dictionary::new(), format!("0 0 {} 10 re f", 10 + i).into_bytes()));
        kids.push(Object::from(doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] })));
    }
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 20 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    let input = tmp("modern_plain.pdf");
    doc.save_modern(&mut std::fs::File::create(&input).unwrap()).unwrap();
    let output = tmp("Processed_modern_plain.pdf");
    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((summary.resampled, summary.removed), (0, 0), "{summary:?}");
    let (a, b) = (std::fs::metadata(&input).unwrap().len(), std::fs::metadata(&output).unwrap().len());
    assert!(b <= a, "output {b} bytes > input {a} bytes");
    assert_eq!(Document::load(&output).unwrap().get_pages().len(), 20);
}

/// Several pages have direct /Resources pointing to the same indirect /XObject dictionary;
/// only page 1 draws the bitmap (replaced). The other pages stop naming it through one shared
/// trimmed dictionary, not one copy each.
#[test]
fn shared_xobject_dictionary_is_trimmed_once() {
    let input = tmp("shared_xo.pdf");
    let output = tmp("Processed_shared_xo.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let rgb = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "BitsPerComponent" => 8, "ColorSpace" => "DeviceRGB" },
        vec![200u8; 12],
    ));
    let xo = doc.add_object(dictionary! { "Im0" => im, "Rgb" => rgb });
    let mut kids = Vec::new();
    for i in 0..4 {
        let content: &str = if i == 0 { "q 36 0 0 36 100 100 cm /Im0 Do Q" } else { "0 0 10 10 re f" };
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        kids.push(Object::from(doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => xo },
        })));
    }
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 4 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
    let pages: Vec<_> = out.get_pages().into_values().collect();
    let xo_refs: Vec<_> = pages[1..]
        .iter()
        .map(|p| {
            let res = out.get_dictionary(*p).unwrap().get(b"Resources").unwrap().as_dict().unwrap();
            res.get(b"XObject").unwrap().as_reference().expect("indirect /XObject")
        })
        .collect();
    assert!(xo_refs.windows(2).all(|w| w[0] == w[1]), "one shared dictionary: {xo_refs:?}");
    let shared = out.get_dictionary(xo_refs[0]).unwrap();
    assert!(!shared.has(b"Im0") && shared.has(b"Rgb"));
}

/// The image page 2 still reaches by `name` (from its own or inherited resources), if any.
fn page2_image_width(out: &Document, name: &[u8]) -> Option<i64> {
    let pages: Vec<_> = out.get_pages().into_values().collect();
    let (res, ids) = out.get_page_resources(pages[1]).ok()?;
    let res = res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok()))?;
    let xo = out.dereference(res.get(b"XObject").ok()?).ok()?.1.as_dict().ok()?;
    let s = out.dereference(xo.get(name).ok()?).ok()?.1.as_stream().ok()?;
    s.dict.get(b"Width").and_then(|w| w.as_i64()).ok()
}

/// The Type 3 font has its own (empty) `/Resources`: its glyph still draws `/Im0`, which a
/// viewer then takes from the page resources. Page 2 shows that glyph, so the original image
/// must stay reachable from page 2.
#[test]
fn type3_glyph_with_empty_resources_keeps_inherited_image() {
    let input = tmp("type3_empty_res.pdf");
    let output = tmp("Processed_type3_empty_res.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let font = type3_font(&mut doc, b"1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm /Im0 Do Q");
    doc.get_dictionary_mut(font).unwrap().set("Resources", Dictionary::new());
    let res = dictionary! { "XObject" => dictionary! { "Im0" => im }, "Font" => dictionary! { "F1" => font } };
    two_pages_inheriting(&input, &mut doc, pages, res, "BT /F1 36 Tf 100 100 Td (a) Tj ET");

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert_eq!(page2_image_width(&out, b"Im0"), Some(600), "Im0 still available to the glyph, untouched");
}

/// A form without /Resources that draws `/Im0` is listed in the inherited resources, but no
/// page invokes it: it does not keep the replaced bitmap alive.
#[test]
fn form_never_drawn_does_not_keep_replaced_bitmap() {
    let input = tmp("unused_form.pdf");
    let output = tmp("Processed_unused_form.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let fx = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] },
        b"q 36 0 0 36 100 100 cm /Im0 Do Q".to_vec(),
    ));
    let res = dictionary! { "XObject" => dictionary! { "Im0" => im, "Fx" => fx } };
    two_pages_inheriting(&input, &mut doc, pages, res, "0 0 10 10 re f");

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
}

/// Shared indirect /Resources list a Type 3 font (no /Resources) whose glyph draws `/Im0`,
/// but page 2 shows no text: the font is never used, so the replaced bitmap goes.
#[test]
fn type3_font_never_used_does_not_keep_replaced_bitmap() {
    let input = tmp("unused_type3.pdf");
    let output = tmp("Processed_unused_type3.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let font = type3_font(&mut doc, b"1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm /Im0 Do Q");
    let res = doc.add_object(dictionary! { "XObject" => dictionary! { "Im0" => im }, "Font" => dictionary! { "F1" => font } });
    let mk = |doc: &mut Document, content: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "Resources" => res, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q");
    let p2 = mk(&mut doc, "0 0 10 10 re f");
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
}

/// A chain of 5000 nested forms (each with its own /Resources), the last one without
/// /Resources drawing `/Im0`. Saving must not overflow the stack: past the nesting limit
/// every name is kept when page 2 draws the chain; a chain nobody draws is not followed.
#[test]
fn deep_form_chain_does_not_crash() {
    for drawn in [true, false] {
        let input = tmp(&format!("deep_chain_{drawn}.pdf"));
        let output = tmp(&format!("Processed_deep_chain_{drawn}.pdf"));
        let mut doc = Document::with_version("1.6");
        let pages = doc.new_object_id();
        let im = doc.add_object(checker_600());
        let bbox = || vec![0.into(), 0.into(), 300.into(), 300.into()];
        let mut next = doc.add_object(Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => bbox() }, b"q 36 0 0 36 100 100 cm /Im0 Do Q".to_vec()));
        for _ in 0..5000 {
            next = doc.add_object(Stream::new(
                dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => bbox(), "Resources" => dictionary! { "XObject" => dictionary! { "N" => next } } },
                b"/N Do".to_vec(),
            ));
        }
        let res = dictionary! { "XObject" => dictionary! { "Im0" => im, "F0" => next } };
        two_pages_inheriting(&input, &mut doc, pages, res, if drawn { "/F0 Do" } else { "0 0 10 10 re f" });

        run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        let out = Document::load(&output).unwrap();
        if drawn {
            assert_eq!(page2_image_width(&out, b"Im0"), Some(600), "too deep to tell: Im0 kept");
        } else {
            assert!(!has_image_600(&out), "old bitmap still in the file");
        }
    }
}

/// A source with a cross-reference stream but no object streams (only plain entries) stays
/// a classic file: no object streams are introduced.
#[test]
fn xref_stream_without_object_streams_stays_classic() {
    let objs: [&str; 4] = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 300] /Contents 4 0 R >>",
        "<< /Length 14 >>\nstream\n0 0 10 10 re f\nendstream",
    ];
    let mut pdf = b"%PDF-1.5\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref_at = pdf.len();
    // /W [1 4 2]: free head, 4 plain objects, the xref stream itself
    let mut rows: Vec<u8> = vec![0, 0, 0, 0, 0, 0xFF, 0xFF];
    for off in offsets.iter().chain(std::iter::once(&xref_at)) {
        rows.push(1);
        rows.extend_from_slice(&(*off as u32).to_be_bytes());
        rows.extend_from_slice(&[0, 0]);
    }
    pdf.extend_from_slice(format!("5 0 obj\n<< /Type /XRef /Size 6 /W [1 4 2] /Root 1 0 R /Length {} >>\nstream\n", rows.len()).as_bytes());
    pdf.extend_from_slice(&rows);
    pdf.extend_from_slice(format!("\nendstream\nendobj\nstartxref\n{xref_at}\n%%EOF\n").as_bytes());
    let input = tmp("xref_stream_plain.pdf");
    std::fs::write(&input, &pdf).unwrap();
    assert_eq!(Document::load(&input).unwrap().get_pages().len(), 1, "fixture readable");

    let output = tmp("Processed_xref_stream_plain.pdf");
    run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    let out = std::fs::read(&output).unwrap();
    assert!(!out.windows(7).any(|w| w == b"/ObjStm"), "no object streams introduced");
    assert_eq!(Document::load(&output).unwrap().get_pages().len(), 1);
}

/// Page 2 selects an ExtGState whose soft mask group (`/SMask /G`, a form without
/// /Resources) draws `/Im0` from the inherited resources; page 1 draws `/Im0` directly
/// (replaced). The mask must still find the original image.
#[test]
fn soft_mask_group_keeps_inherited_image() {
    let input = tmp("smask_group.pdf");
    let output = tmp("Processed_smask_group.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let group = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
                      "Group" => dictionary! { "S" => "Transparency", "CS" => "DeviceGray" } },
        b"q 36 0 0 36 100 100 cm /Im0 Do Q".to_vec(),
    ));
    let res = dictionary! {
        "XObject" => dictionary! { "Im0" => im },
        "ExtGState" => dictionary! { "GS1" => dictionary! { "Type" => "ExtGState", "SMask" => dictionary! { "Type" => "Mask", "S" => "Luminosity", "G" => group } } },
    };
    two_pages_inheriting(&input, &mut doc, pages, res, "q /GS1 gs 0 0 300 300 re f Q");

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert_eq!(out.get_page_content(pages[1]).trim_ascii_end(), b"q /GS1 gs 0 0 300 300 re f Q");
    assert_eq!(page2_image_width(&out, b"Im0"), Some(600), "Im0 still available to the soft mask, untouched");
}

/// Two Type 3 fonts share one glyph procedure that draws `/Im0`: font A has its own
/// `/Im0` (a small gray image), font B has no /Resources and takes `/Im0` from the page.
/// Page 2 shows both; page 1 draws `/Im0` directly (replaced). Visiting the glyph for font A
/// must not hide that font B needs the page's original image.
#[test]
fn glyph_shared_by_two_type3_fonts_keeps_inherited_image() {
    let input = tmp("shared_glyph.pdf");
    let output = tmp("Processed_shared_glyph.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let gray = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray" },
        vec![128u8; 4],
    ));
    let glyph = doc.add_object(Stream::new(Dictionary::new(), b"1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm /Im0 Do Q".to_vec()));
    let font = |doc: &mut Document, own: Option<Dictionary>| {
        let mut f = dictionary! {
            "Type" => "Font", "Subtype" => "Type3",
            "FontBBox" => vec![0.into(), 0.into(), 1000.into(), 1000.into()],
            "FontMatrix" => vec![0.001.into(), 0.into(), 0.into(), 0.001.into(), 0.into(), 0.into()],
            "CharProcs" => dictionary! { "a" => glyph },
            "Encoding" => dictionary! { "Type" => "Encoding", "Differences" => vec![97.into(), Object::Name(b"a".to_vec())] },
            "FirstChar" => 97, "LastChar" => 97, "Widths" => vec![1000.into()],
        };
        if let Some(r) = own {
            f.set("Resources", r);
        }
        doc.add_object(f)
    };
    let fa = font(&mut doc, Some(dictionary! { "XObject" => dictionary! { "Im0" => gray } }));
    let fb = font(&mut doc, None);
    let res = dictionary! { "XObject" => dictionary! { "Im0" => im }, "Font" => dictionary! { "FA" => fa, "FB" => fb } };
    let p2 = "BT /FA 36 Tf 100 100 Td (a) Tj /FB 36 Tf 50 0 Td (a) Tj ET";
    two_pages_inheriting(&input, &mut doc, pages, res, p2);

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert_eq!(out.get_page_content(pages[1]).trim_ascii_end(), p2.as_bytes());
    assert_eq!(page2_image_width(&out, b"Im0"), Some(600), "Im0 still available to font B's glyph, untouched");
}

/// A form drawn by page 2 lists the bitmap in its own /Resources but does not draw it;
/// page 1 draws the bitmap directly (replaced). The form stops naming it, so only the new
/// bitmap is saved, and the form still renders what it draws.
#[test]
fn form_resources_naming_replaced_bitmap_are_trimmed() {
    let input = tmp("form_lists_image.pdf");
    let output = tmp("Processed_form_lists_image.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let rgb = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "BitsPerComponent" => 8, "ColorSpace" => "DeviceRGB" },
        vec![200u8; 12],
    ));
    let fo = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
                      "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im, "Rgb" => rgb } } },
        b"q 10 0 0 10 0 0 cm /Rgb Do Q".to_vec(),
    ));
    let mk = |doc: &mut Document, content: &str, xo: Dictionary| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => xo },
        })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q", dictionary! { "Im0" => im });
    let p2 = mk(&mut doc, "/Fo Do", dictionary! { "Fo" => fo });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
    let bitmaps = out.objects.values().filter(|o| o.as_stream().is_ok_and(|s| s.dict.get(b"BitsPerComponent").and_then(|b| b.as_i64()).ok() == Some(1))).count();
    assert_eq!(bitmaps, 1, "only the resampled bitmap");
    let pages: Vec<_> = out.get_pages().into_values().collect();
    let res = out.get_dictionary(pages[1]).unwrap().get(b"Resources").unwrap().as_dict().unwrap();
    let xo = out.dereference(res.get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
    let fo = out.dereference(xo.get(b"Fo").unwrap()).unwrap().1.as_stream().unwrap();
    let fo_xo = out.dereference(out.dereference(fo.dict.get(b"Resources").unwrap()).unwrap().1.as_dict().unwrap().get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
    assert!(!fo_xo.has(b"Im0") && fo_xo.has(b"Rgb"), "form keeps what it draws");
}

/// A classic file with /Info, /ID, an outline and named destinations pointing to page 2:
/// after objects are dropped (the bleed strip) and the rest renumbered, every reference
/// still points to the right object.
#[test]
fn renumbered_classic_file_keeps_outline_info_and_destinations() {
    let src = tmp("outline_src.pdf");
    sample(&src);
    let mut doc = Document::load(&src).unwrap();
    let page_ids: Vec<_> = doc.get_pages().into_values().collect();
    let info = doc.add_object(dictionary! { "Title" => Object::string_literal("Prova"), "Producer" => Object::string_literal("InDesign") });
    doc.trailer.set("Info", info);
    let id = Object::Array(vec![Object::String(b"0123456789abcdef".to_vec(), lopdf::StringFormat::Hexadecimal), Object::String(b"fedcba9876543210".to_vec(), lopdf::StringFormat::Hexadecimal)]);
    doc.trailer.set("ID", id.clone());
    let outlines = doc.new_object_id();
    let item = doc.add_object(dictionary! {
        "Title" => Object::string_literal("Pagina 2"), "Parent" => outlines,
        "Dest" => vec![page_ids[1].into(), "Fit".into()],
    });
    doc.objects.insert(outlines, Object::Dictionary(dictionary! { "Type" => "Outlines", "First" => item, "Last" => item, "Count" => 1 }));
    let dests = doc.add_object(dictionary! { "Names" => vec![Object::string_literal("p2"), Object::Array(vec![page_ids[1].into(), "Fit".into()])] });
    let cat = doc.trailer.get(b"Root").unwrap().as_reference().unwrap();
    let c = doc.get_dictionary_mut(cat).unwrap();
    c.set("Outlines", outlines);
    c.set("Names", dictionary! { "Dests" => dests });
    let input = tmp("outline.pdf");
    doc.save(&input).unwrap();

    let output = tmp("Processed_outline.pdf");
    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.removed, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert_eq!(pages.len(), 2);
    assert_eq!(out.trailer.get(b"ID").unwrap(), &id);
    let info = out.trailer.get(b"Info").and_then(|o| out.dereference(o)).unwrap().1.as_dict().unwrap();
    assert_eq!(info.get(b"Title").unwrap().as_str().unwrap(), b"Prova");
    let cat = out.catalog().unwrap();
    let ol = out.dereference(cat.get(b"Outlines").unwrap()).unwrap().1.as_dict().unwrap();
    let item = out.dereference(ol.get(b"First").unwrap()).unwrap().1.as_dict().unwrap();
    assert_eq!(item.get(b"Title").unwrap().as_str().unwrap(), b"Pagina 2");
    let dest = item.get(b"Dest").unwrap().as_array().unwrap();
    assert_eq!(dest[0].as_reference().unwrap(), pages[1], "outline still points to page 2");
    let names = out.dereference(cat.get(b"Names").unwrap()).unwrap().1.as_dict().unwrap();
    let dests = out.dereference(names.get(b"Dests").unwrap()).unwrap().1.as_dict().unwrap();
    let arr = dests.get(b"Names").unwrap().as_array().unwrap();
    assert_eq!(arr[1].as_array().unwrap()[0].as_reference().unwrap(), pages[1], "named destination still points to page 2");
    // no reference left dangling
    for o in out.objects.values() {
        fn refs(o: &Object, out: &mut Vec<lopdf::ObjectId>) {
            match o {
                Object::Reference(r) => out.push(*r),
                Object::Array(a) => a.iter().for_each(|x| refs(x, out)),
                Object::Dictionary(d) => d.iter().for_each(|(_, x)| refs(x, out)),
                Object::Stream(s) => s.dict.iter().for_each(|(_, x)| refs(x, out)),
                _ => {}
            }
        }
        let mut v = Vec::new();
        refs(o, &mut v);
        for r in v {
            assert!(out.objects.contains_key(&r), "dangling reference {r:?}");
        }
    }
}

/// An annotation appearance stream without /Resources of its own (painted with the page's
/// resources by some viewers) that draws `/Im0`.
fn appearance_drawing_im0(doc: &mut Document) -> lopdf::ObjectId {
    let ap = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 50.into(), 50.into()] },
        b"q 50 0 0 50 0 0 cm /Im0 Do Q".to_vec(),
    ));
    doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Stamp", "Rect" => vec![0.into(), 0.into(), 50.into(), 50.into()],
        "AP" => dictionary! { "N" => ap },
    })
}

/// The name `/Im0` in the page's resources (after following the inheritance) points to the
/// original 600×600 bitmap.
fn page_im0_is_original(out: &Document, page: lopdf::ObjectId) -> bool {
    let (res, ids) = out.get_page_resources(page).unwrap();
    let Some(res) = res.or_else(|| ids.first().and_then(|i| out.get_dictionary(*i).ok())) else { return false };
    let Ok(xo) = out.dereference(res.get(b"XObject").unwrap()).unwrap().1.as_dict() else { return false };
    xo.get(b"Im0")
        .ok()
        .and_then(|o| out.dereference(o).ok())
        .and_then(|(_, o)| o.as_stream().ok())
        .is_some_and(|s| s.dict.get(b"Width").and_then(|w| w.as_i64()).ok() == Some(600))
}

/// The page draws the bitmap (replaced) and an annotation on the same page draws it too
/// through the page's resources: the name and the original image stay for the annotation.
#[test]
fn annotation_appearance_on_same_page_keeps_image() {
    let input = tmp("annot_same_page.pdf");
    let output = tmp("Processed_annot_same_page.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let annot = appearance_drawing_im0(&mut doc);
    let c = doc.add_object(Stream::new(Dictionary::new(), b"q 36 0 0 36 100 100 cm /Im0 Do Q".to_vec()));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } }, "Annots" => vec![annot.into()],
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let page = *out.get_pages().values().next().unwrap();
    assert!(page_im0_is_original(&out, page), "the annotation lost the image it draws");
}

/// Two pages inherit the bitmap from the /Pages node; page 1 draws it (replaced), page 2
/// draws nothing in its content but has an annotation that draws it with the inherited
/// resources: the inherited name and the original image stay.
#[test]
fn annotation_appearance_keeps_inherited_image() {
    let input = tmp("annot_inherited.pdf");
    let output = tmp("Processed_annot_inherited.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let annot = appearance_drawing_im0(&mut doc);
    let mk = |doc: &mut Document, content: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()] })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q");
    let p2 = mk(&mut doc, "0 0 10 10 re f");
    doc.get_dictionary_mut(p2).unwrap().set("Annots", vec![annot.into()]);
    doc.objects.insert(pages, Object::Dictionary(dictionary! {
        "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2,
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
    }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    let pages: Vec<_> = out.get_pages().into_values().collect();
    assert!(page_im0_is_original(&out, pages[1]), "the annotation of page 2 lost the image it draws");
}

/// Two forms share one indirect /Resources dictionary naming the bitmap they do not draw;
/// page 1 draws the bitmap (replaced). Both forms lose the name through one shared trimmed
/// copy, not one copy each.
#[test]
fn forms_sharing_resources_get_one_trimmed_copy() {
    let input = tmp("forms_shared_res.pdf");
    let output = tmp("Processed_forms_shared_res.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let rgb = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 2, "Height" => 2, "BitsPerComponent" => 8, "ColorSpace" => "DeviceRGB" },
        vec![200u8; 12],
    ));
    let shared = doc.add_object(dictionary! { "XObject" => dictionary! { "Im0" => im, "Rgb" => rgb } });
    let form = |doc: &mut Document, s: &str| {
        doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 300.into(), 300.into()], "Resources" => shared },
            s.as_bytes().to_vec(),
        ))
    };
    let fa = form(&mut doc, "q 10 0 0 10 0 0 cm /Rgb Do Q");
    let fb = form(&mut doc, "q 20 0 0 20 0 0 cm /Rgb Do Q");
    let mk = |doc: &mut Document, content: &str, xo: Dictionary| {
        let c = doc.add_object(Stream::new(Dictionary::new(), content.as_bytes().to_vec()));
        doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c, "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => xo },
        })
    };
    let p1 = mk(&mut doc, "q 36 0 0 36 100 100 cm /Im0 Do Q", dictionary! { "Im0" => im });
    let p2 = mk(&mut doc, "/Fa Do /Fb Do", dictionary! { "Fa" => fa, "Fb" => fb });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let summary = run(JobInput { input: input.clone(), output: output.clone(), settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(summary.resampled, 1, "{summary:?}");
    let out = Document::load(&output).unwrap();
    assert!(!has_image_600(&out), "old bitmap still in the file");
    let pages: Vec<_> = out.get_pages().into_values().collect();
    let res = out.get_dictionary(pages[1]).unwrap().get(b"Resources").unwrap().as_dict().unwrap();
    let xo = out.dereference(res.get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
    let form_res = |name: &[u8]| {
        let f = out.dereference(xo.get(name).unwrap()).unwrap().1.as_stream().unwrap();
        f.dict.get(b"Resources").unwrap().as_reference().expect("indirect resources")
    };
    let (ra, rb) = (form_res(b"Fa"), form_res(b"Fb"));
    assert_eq!(ra, rb, "both forms point to the same trimmed resources");
    let fxo = out.dereference(out.get_dictionary(ra).unwrap().get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
    assert!(!fxo.has(b"Im0") && fxo.has(b"Rgb"), "forms keep what they draw");
}

#[test]
fn named_indexed_colorspace_keeps_polarity_holes_and_recolor() {
    use jbj_lib::pdf::extract;

    let make_pdf = |name: &str, pt: f64| {
        let input = tmp(name);
        let mut doc = Document::with_version("1.6");
        let pages = doc.new_object_id();
        let (w, h) = (200usize, 200usize);
        let row = w.div_ceil(8);
        // top half = sample 0 (white in Indexed [white, black]), bottom half = sample 1 (black)
        let mut data = vec![0x00u8; row * h];
        for y in h / 2..h {
            data[y * row..(y + 1) * row].fill(0xFF);
        }
        let im = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 1,
                "ColorSpace" => "CS0",
            },
            data,
        ));
        let cs0 = Object::Array(vec![
            Object::Name(b"Indexed".to_vec()),
            Object::Name(b"DeviceRGB".to_vec()),
            1.into(),
            Object::String(vec![255, 255, 255, 0, 0, 0], lopdf::StringFormat::Hexadecimal),
        ]);
        let content = format!("q {pt} 0 0 {pt} 20 20 cm /Im0 Do Q");
        let c = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Im0" => im },
                "ColorSpace" => dictionary! { "CS0" => cs0 },
            },
        });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        doc.save(&input).unwrap();
        input
    };

    // Subcase A: resize + holes + DeviceGray + K ink at 70%
    let input_a = make_pdf("named_idx_a.pdf", 72.0);
    let output_a = tmp("Processed_named_idx_a.pdf");
    let mut s = settings(false);
    s.lighten_solid_blacks = true;
    s.black_coverage = 0.85;
    s.rewrite_black = true;
    s.mask_black_level = 0.7;
    s.device_gray = true;
    let sum_a = run(JobInput { input: input_a, output: output_a.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum_a.resampled, sum_a.lightened, sum_a.device_gray), (1, 1, 1), "{sum_a:?}");
    let out_a = Document::load(&output_a).unwrap();
    let page_a = *out_a.get_pages().values().next().unwrap();
    let (res_a, _) = out_a.get_page_resources(page_a).unwrap();
    let xo_a = res_a.unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let st_a = out_a.dereference(xo_a.iter().next().unwrap().1).unwrap().1.as_stream().unwrap();
    assert_eq!(st_a.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceGray");
    let dec_a: Vec<f32> = st_a.dict.get(b"Decode").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect();
    assert!((dec_a[0] - 1.0).abs() < 1e-4 && (dec_a[1] - 0.3).abs() < 1e-4, "expected [1.0, 0.3], got {dec_a:?}");
    let bm_a = extract::bitmap(&out_a, st_a, None, false).unwrap();
    assert_eq!(bm_a.photometric, 0, "WhiteIsZero preserved");
    let top_black: u64 = (0..bm_a.height * 4 / 10).flat_map(|y| (0..bm_a.width).map(move |x| (x, y))).filter(|&(x, y)| bm_a.is_black(x, y)).count() as u64;
    assert_eq!(top_black, 0, "white paper must not receive holes");
    let bot_start = bm_a.height * 6 / 10;
    let bot_total = ((bm_a.height - bot_start) * bm_a.width) as f64;
    let bot_black = (bot_start..bm_a.height).flat_map(|y| (0..bm_a.width).map(move |x| (x, y))).filter(|&(x, y)| bm_a.is_black(x, y)).count() as f64;
    assert!(bot_black / bot_total > 0.70 && bot_black / bot_total < 0.96, "solid black should have holes, ratio={}", bot_black / bot_total);

    // Subcase B: exact DPI, in-place Indexed recolor without DeviceGray
    let exact_pt = 200.0 / 812.8 * 72.0;
    let input_b = make_pdf("named_idx_b.pdf", exact_pt);
    let output_b = tmp("Processed_named_idx_b.pdf");
    let mut s_b = settings(false);
    s_b.rewrite_black = true;
    s_b.mask_black_level = 0.7;
    let sum_b = run(JobInput { input: input_b, output: output_b.clone(), settings: &s_b, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum_b.resampled, sum_b.recolored), (0, 1), "{sum_b:?}");
    let out_b = Document::load(&output_b).unwrap();
    let page_b = *out_b.get_pages().values().next().unwrap();
    let (res_b, _) = out_b.get_page_resources(page_b).unwrap();
    let res_b = res_b.unwrap();
    let xo_b = res_b.get(b"XObject").unwrap().as_dict().unwrap();
    let st_b = out_b.dereference(xo_b.get(b"Im0").unwrap()).unwrap().1.as_stream().unwrap();
    let cs_b = st_b.dict.get(b"ColorSpace").unwrap().as_array().unwrap();
    assert_eq!(cs_b[3].as_str().unwrap(), &[255, 255, 255, 77, 77, 77]);
    let orig_cs0 = res_b.get(b"ColorSpace").unwrap().as_dict().unwrap().get(b"CS0").unwrap().as_array().unwrap();
    assert_eq!(orig_cs0[3].as_str().unwrap(), &[255, 255, 255, 0, 0, 0], "/CS0 resource stays untouched");

    // Subcase C: exact DPI, in-place DeviceGray
    let input_c = make_pdf("named_idx_c.pdf", exact_pt);
    let output_c = tmp("Processed_named_idx_c.pdf");
    let mut s_c = settings(false);
    s_c.device_gray = true;
    let sum_c = run(JobInput { input: input_c, output: output_c.clone(), settings: &s_c, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum_c.resampled, sum_c.device_gray), (0, 1), "{sum_c:?}");
    let out_c = Document::load(&output_c).unwrap();
    let page_c = *out_c.get_pages().values().next().unwrap();
    let (res_c, _) = out_c.get_page_resources(page_c).unwrap();
    let xo_c = res_c.unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let st_c = out_c.dereference(xo_c.get(b"Im0").unwrap()).unwrap().1.as_stream().unwrap();
    assert_eq!(st_c.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceGray");
    let dec_c: Vec<f32> = st_c.dict.get(b"Decode").unwrap().as_array().unwrap().iter().map(|o| o.as_float().unwrap()).collect();
    assert_eq!(dec_c, vec![1.0, 0.0]);
}

#[test]
fn named_calgray_colorspace_works_with_grayscale_split() {
    let input = tmp("named_calgray.pdf");
    let output = tmp("Processed_named_calgray.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let (w, h) = (100usize, 100usize);
    let mut px = vec![180u8; w * h];
    for y in h / 2..h {
        px[y * w..(y + 1) * w].fill(2);
    }
    let im = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 8,
            "ColorSpace" => "CSG",
        },
        px,
    ));
    let form = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 72.into(), 72.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        },
        b"q 72 0 0 72 0 0 cm /Im0 Do Q".to_vec(),
    ));
    let calgray = Object::Array(vec![
        Object::Name(b"CalGray".to_vec()),
        dictionary! { "WhitePoint" => vec![1.into(), 1.into(), 1.into()] }.into(),
    ]);
    let c = doc.add_object(Stream::new(Dictionary::new(), b"/Fm Do".to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! { "Fm" => form },
            "ColorSpace" => dictionary! { "CSG" => calgray },
        },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.grayscale = true;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 1, "{sum:?}");
    let out = Document::load(&output).unwrap();
    let page_out = *out.get_pages().values().next().unwrap();
    let (res, _) = out.get_page_resources(page_out).unwrap();
    let xo = res.unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let fm = out.dereference(xo.get(b"Fm").unwrap()).unwrap().1.as_stream().unwrap();
    let fm_xo = fm.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let mut found_mask = false;
    let mut found_gray = false;
    for (_, v) in fm_xo.iter() {
        let st = out.dereference(v).unwrap().1.as_stream().unwrap();
        if st.dict.get(b"ImageMask").ok().and_then(|o| o.as_bool().ok()) == Some(true) {
            found_mask = true;
        } else if st.dict.get(b"BitsPerComponent").ok().and_then(|o| o.as_i64().ok()) == Some(8) {
            found_gray = true;
            let cs = st.dict.get(b"ColorSpace").unwrap().as_array().unwrap();
            assert_eq!(cs[0].as_name().unwrap(), b"CalGray");
        }
    }
    assert!(found_mask && found_gray, "split must keep mask and resolved CalGray residue");
}

#[test]
fn shared_xobject_in_place_color_change_does_not_alter_other_uses() {
    let exact_pt = 200.0 / 812.8 * 72.0;
    let row = 200usize.div_ceil(8);

    // Case A: same Image XObject on Page 1 (CS0 = black) and Page 2 (CS0 = red)
    {
        let input = tmp("shared_cs_pages.pdf");
        let output = tmp("Processed_shared_cs_pages.pdf");
        let mut doc = Document::with_version("1.6");
        let pages = doc.new_object_id();
        let im = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => 200, "Height" => 200, "BitsPerComponent" => 1,
                "ColorSpace" => "CS0",
            },
            vec![0xFFu8; row * 200],
        ));
        let mk_page = |doc: &mut Document, rgb: Vec<u8>| {
            let cs0 = Object::Array(vec![
                Object::Name(b"Indexed".to_vec()),
                Object::Name(b"DeviceRGB".to_vec()),
                1.into(),
                Object::String(rgb, lopdf::StringFormat::Hexadecimal),
            ]);
            let c = doc.add_object(Stream::new(Dictionary::new(), format!("q {exact_pt} 0 0 {exact_pt} 20 20 cm /Im0 Do Q").into_bytes()));
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages, "Contents" => c,
                "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
                "Resources" => dictionary! {
                    "XObject" => dictionary! { "Im0" => im },
                    "ColorSpace" => dictionary! { "CS0" => cs0 },
                },
            })
        };
        let p1 = mk_page(&mut doc, vec![255, 255, 255, 0, 0, 0]);
        let p2 = mk_page(&mut doc, vec![255, 255, 255, 255, 0, 0]);
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        doc.save(&input).unwrap();

        let mut s = settings(false);
        s.device_gray = true;
        let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!((sum.resampled, sum.device_gray), (0, 1), "{sum:?}");

        let out = Document::load(&output).unwrap();
        let out_pages: Vec<_> = out.get_pages().into_values().collect();
        let p1_xo = out.get_dictionary(out_pages[0]).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
        let (_, p1_im_ref) = p1_xo.iter().next().unwrap();
        let p1_im = out.dereference(p1_im_ref).unwrap().1.as_stream().unwrap();
        assert_eq!(p1_im.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceGray");

        let p2_res = out.get_dictionary(out_pages[1]).unwrap().get(b"Resources").unwrap().as_dict().unwrap();
        let p2_xo = p2_res.get(b"XObject").unwrap().as_dict().unwrap();
        let p2_im = out.dereference(p2_xo.get(b"Im0").unwrap()).unwrap().1.as_stream().unwrap();
        assert_eq!(p2_im.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"CS0", "Page 2 must keep /CS0 (red)");
        let p2_cs0 = p2_res.get(b"ColorSpace").unwrap().as_dict().unwrap().get(b"CS0").unwrap().as_array().unwrap();
        assert_eq!(p2_cs0[3].as_str().unwrap(), &[255, 255, 255, 255, 0, 0]);
    }

    // Case B: same Image XObject drawn directly on Page 1 AND by an annotation appearance on Page 1
    {
        let input = tmp("shared_annot_in_place.pdf");
        let output = tmp("Processed_shared_annot_in_place.pdf");
        let mut doc = Document::with_version("1.6");
        let pages = doc.new_object_id();
        let im = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => 200, "Height" => 200, "BitsPerComponent" => 1,
                // black / white palette over RGB (1 bit per RGB component would be 3 bits per pixel)
                "ColorSpace" => vec![
                    Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceRGB".to_vec()), 1.into(),
                    Object::String(vec![0, 0, 0, 255, 255, 255], lopdf::StringFormat::Hexadecimal),
                ],
            },
            vec![0x00u8; row * 200],
        ));
        let ap = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 50.into(), 50.into()] },
            b"q 50 0 0 50 0 0 cm /Im0 Do Q".to_vec(),
        ));
        let annot = doc.add_object(dictionary! {
            "Type" => "Annot", "Subtype" => "Stamp", "Rect" => vec![0.into(), 0.into(), 50.into(), 50.into()],
            "AP" => dictionary! { "N" => ap },
        });
        let c = doc.add_object(Stream::new(Dictionary::new(), format!("q {exact_pt} 0 0 {exact_pt} 20 20 cm /Im0 Do Q").into_bytes()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
            "Annots" => vec![annot.into()],
        });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        doc.save(&input).unwrap();

        let mut s = settings(false);
        s.device_gray = true;
        let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!((sum.resampled, sum.device_gray), (0, 1), "{sum:?}");

        let out = Document::load(&output).unwrap();
        let page_out = *out.get_pages().values().next().unwrap();
        let text = String::from_utf8(out.get_page_content(page_out)).unwrap();
        assert!(text.contains("/JBJ_Im0_1 Do") && !text.contains("/Im0 Do"), "{text}");
        let xo = out.get_dictionary(page_out).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
        let orig = out.dereference(xo.get(b"Im0").expect("/Im0 kept for annotation")).unwrap().1.as_stream().unwrap();
        assert_eq!(orig.dict.get(b"ColorSpace").unwrap().as_array().unwrap()[1].as_name().unwrap(), b"DeviceRGB");
        let cloned = out.dereference(xo.get(b"JBJ_Im0_1").expect("cloned DeviceGray image")).unwrap().1.as_stream().unwrap();
        assert_eq!(cloned.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceGray");
    }
}

#[test]
fn mixed_pdf_with_grayscale_on_skips_color_and_leaves_unsupported_intact() {
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;

    let flate_stream = |mut dict: Dictionary, raw: &[u8]| {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(raw).unwrap();
        dict.set("Filter", "FlateDecode");
        Stream::new(dict, enc.finish().unwrap())
    };

    let input = tmp("mixed_gray_unsupported.pdf");
    let output = tmp("Processed_mixed_gray_unsupported.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();

    let bmp_stream = checker_600();
    let bmp = doc.add_object(bmp_stream.clone());
    let cmyk_stream = flate_stream(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 100, "Height" => 100, "BitsPerComponent" => 8, "ColorSpace" => "DeviceCMYK"
        },
        &vec![128u8; 100 * 100 * 4],
    );
    let cmyk = doc.add_object(cmyk_stream.clone());
    let rgb_stream = flate_stream(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 100, "Height" => 100, "BitsPerComponent" => 8, "ColorSpace" => "DeviceRGB"
        },
        &vec![200u8; 100 * 100 * 3],
    );
    let rgb_bleed = doc.add_object(rgb_stream.clone());
    let gray4_stream = flate_stream(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 100, "Height" => 100, "BitsPerComponent" => 4, "ColorSpace" => "DeviceGray"
        },
        &vec![0x88u8; 50 * 100],
    );
    let gray4 = doc.add_object(gray4_stream.clone());
    let ccitt_k1_stream = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 100, "Height" => 100, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
            "Filter" => "CCITTFaxDecode", "DecodeParms" => dictionary! { "K" => 1, "Columns" => 100 }
        },
        vec![0u8; 32],
    );
    let ccitt_k1 = doc.add_object(ccitt_k1_stream.clone());
    let smask = doc.add_object(flate_stream(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 100, "Height" => 100, "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray"
        },
        &vec![255u8; 100 * 100],
    ));
    let with_smask_stream = flate_stream(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 100, "Height" => 100, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
            "SMask" => smask
        },
        &vec![0u8; 13 * 100],
    );
    let with_smask = doc.add_object(with_smask_stream.clone());

    // Page 1: supported 1-bit bitmap (resized) + CMYK/RGB (ignored) + 4-bit grayscale (non-1-bit unsupported -> left_unsupported).
    let content1 = b"q 72 0 0 72 40 40 cm /Bmp Do Q \
        q 24 0 0 24 150 40 cm /Cmyk Do Q \
        q 8 0 0 80 0 100 cm /RgbBleed Do Q \
        q 24 0 0 24 40 150 cm /Gray4 Do Q"
        .to_vec();
    let c1 = doc.add_object(Stream::new(Dictionary::new(), content1));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c1,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "TrimBox" => vec![10.into(), 10.into(), 290.into(), 290.into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! {
                "Bmp" => bmp,
                "Cmyk" => cmyk,
                "RgbBleed" => rgb_bleed,
                "Gray4" => gray4,
            }
        },
    });

    // Page 2: also draws shared Bmp plus unsupported 1-bit formats (CCITT K>0, /SMask) -> whole page stays byte-identical.
    let content2 = b"q 72 0 0 72 40 40 cm /Bmp Do Q \
        q 12 0 0 12 150 150 cm /CcittK1 Do Q \
        q 12 0 0 12 200 150 cm /WithSmask Do Q"
        .to_vec();
    let c2 = doc.add_object(Stream::new(Dictionary::new(), content2.clone()));
    let p2_res = dictionary! {
        "XObject" => dictionary! {
            "Bmp" => bmp,
            "CcittK1" => ccitt_k1,
            "WithSmask" => with_smask,
        }
    };
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c2,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "TrimBox" => vec![10.into(), 10.into(), 290.into(), 290.into()],
        "Resources" => p2_res.clone(),
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.grayscale = true;
    s.enable_remove_strips = true;
    s.enable_resize = true;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum.resampled, sum.removed, sum.left_unsupported), (1, 0, 3), "{sum:?}");
    assert_eq!(sum.untouched_pages, vec![2], "{sum:?}");

    let out = Document::load(&output).unwrap();
    let out_pages: Vec<_> = out.get_pages().into_values().collect();
    let p1_drawn = jbj_lib::pdf::write::drawn_names(&out.get_page_content(out_pages[0]));
    assert!(p1_drawn.contains("Cmyk") && p1_drawn.contains("RgbBleed") && p1_drawn.contains("Gray4"), "{p1_drawn:?}");
    assert!(!p1_drawn.contains("Bmp") && p1_drawn.contains("JBJ_Bmp_1"), "Page 1 Bmp resampled: {p1_drawn:?}");
    let xo1 = out.get_dictionary(out_pages[0]).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    assert_eq!(out.dereference(xo1.get(b"Cmyk").unwrap()).unwrap().1.as_stream().unwrap().content, cmyk_stream.content);
    assert_eq!(out.dereference(xo1.get(b"RgbBleed").unwrap()).unwrap().1.as_stream().unwrap().content, rgb_stream.content);
    assert_eq!(out.dereference(xo1.get(b"Gray4").unwrap()).unwrap().1.as_stream().unwrap().content, gray4_stream.content);

    // Page 2 and every object it references remain untouched byte-for-byte.
    let p2_raw_stream = out
        .dereference(out.get_dictionary(out_pages[1]).unwrap().get(b"Contents").unwrap())
        .unwrap()
        .1
        .as_stream()
        .unwrap();
    assert_eq!(p2_raw_stream.content, content2);
    let xo2 = out.get_dictionary(out_pages[1]).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    assert!(xo2.has(b"Bmp") && xo2.has(b"CcittK1") && xo2.has(b"WithSmask"));
    assert_eq!(out.dereference(xo2.get(b"Bmp").unwrap()).unwrap().1.as_stream().unwrap().content, bmp_stream.content);
    assert_eq!(out.dereference(xo2.get(b"CcittK1").unwrap()).unwrap().1.as_stream().unwrap().content, ccitt_k1_stream.content);
    let sm_out = out.dereference(xo2.get(b"WithSmask").unwrap()).unwrap().1.as_stream().unwrap();
    assert_eq!(sm_out.content, with_smask_stream.content);
    assert!(sm_out.dict.has(b"SMask"), "SMask must remain intact");
}

#[test]
fn rotated_images_on_asymmetric_printer_keep_bounds_and_orientation() {
    use jbj_lib::pdf::extract;
    use jbj_lib::pdf::geom::{Affine, Rect};
    use lopdf::content::Content;

    let input = tmp("rotated_asymmetric.pdf");
    let w = 600usize;
    let h = 300usize;
    let row = w.div_ceil(8);
    let mut data = vec![0xFFu8; row * h];
    for y in 0..h / 4 {
        for x in 0..w / 4 {
            data[y * row + x / 8] &= !(0x80 >> (x % 8));
        }
    }
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
        },
        data,
    ));

    let rot_ctm = |deg: f64, sx: f64, sy: f64, tx: f64, ty: f64| {
        let r = deg.to_radians();
        let (c, s) = (r.cos(), r.sin());
        Affine::new(c * sx, s * sx, -s * sy, c * sy, tx, ty)
    };
    let placements = [
        rot_ctm(90.0, 72.0, 36.0, 150.0, 100.0),
        rot_ctm(180.0, 72.0, 36.0, 250.0, 250.0),
        rot_ctm(135.0, 72.0, 36.0, 250.0, 250.0),
        rot_ctm(30.0, 72.0, 36.0, 200.0, 200.0),
    ];
    let mut kids = Vec::new();
    for ctm in placements {
        let [a, b, c, d, e, f] = ctm.to_array();
        let body = format!("q {a:.6} {b:.6} {c:.6} {d:.6} {e:.6} {f:.6} cm /Im0 Do Q");
        let cs = doc.add_object(Stream::new(Dictionary::new(), body.into_bytes()));
        let p = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => cs,
            "MediaBox" => vec![0.into(), 0.into(), 500.into(), 500.into()],
            "TrimBox" => vec![10.into(), 10.into(), 490.into(), 490.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        });
        kids.push(p.into());
    }
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 4 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let single_draw_of = |d: &Document, page_id: lopdf::ObjectId| -> (Affine, String) {
        let ops = Content::decode(&d.get_page_content(page_id)).unwrap().operations;
        let mut ctm = Affine::IDENTITY;
        let mut stack = Vec::new();
        for op in ops {
            match op.operator.as_str() {
                "q" => stack.push(ctm),
                "Q" => ctm = stack.pop().unwrap_or(ctm),
                "cm" if op.operands.len() == 6 => {
                    let v: Vec<f64> = op.operands.iter().map(|o| o.as_float().unwrap() as f64).collect();
                    ctm = ctm.concat(Affine::new(v[0], v[1], v[2], v[3], v[4], v[5]));
                }
                "Do" => {
                    let name = String::from_utf8(op.operands[0].as_name().unwrap().to_vec()).unwrap();
                    return (ctm, name);
                }
                _ => {}
            }
        }
        panic!("no Do found on page");
    };
    let map_pt = |m: Affine, u: f64, v: f64| (m.a * u + m.c * v + m.e, m.b * u + m.d * v + m.f);
    let patch_black = |bm: &jbj_lib::imaging::tiff::Bitmap, m: Affine, (px, py): (f64, f64)| -> usize {
        let inv = m.inverse().unwrap();
        let (u, v) = map_pt(inv, px, py);
        let cx = (u * bm.width as f64) as i32;
        let cy = ((1.0 - v) * bm.height as f64) as i32;
        let mut black = 0;
        for dy in -2..=2 {
            for dx in -2..=2 {
                let x = cx + dx;
                let y = cy + dy;
                if x >= 0 && y >= 0 && (x as u32) < bm.width && (y as u32) < bm.height && bm.is_black(x as u32, y as u32) {
                    black += 1;
                }
            }
        }
        black
    };

    for algo in ["copydot", "mitchell"] {
        let output = tmp(&format!("Processed_rot_{algo}.pdf"));
        let mut s = settings(false);
        s.printers = vec![Printer { name: "Xerox Nuvera".into(), x: 1200.0, y: 600.0 }];
        s.algorithm = algo.into();
        let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!(sum.resampled, 4, "{algo}: {sum:?}");

        let out = Document::load(&output).unwrap();
        let out_pages: Vec<_> = out.get_pages().into_values().collect();
        assert_eq!(out_pages.len(), 4);

        for (idx, (&pid, &in_m)) in out_pages.iter().zip(placements.iter()).enumerate() {
            let (out_m, name) = single_draw_of(&out, pid);
            let xo = out.get_dictionary(pid).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
            let stream = out.dereference(xo.get(name.as_bytes()).unwrap()).unwrap().1.as_stream().unwrap();
            let bm = extract::bitmap(&out, stream, None, false).unwrap();

            let expected_rect = Rect::placed(in_m);
            let actual_rect = Rect::placed(out_m);
            assert!(
                (expected_rect.min_x - actual_rect.min_x).abs() < 0.5
                    && (expected_rect.max_x - actual_rect.max_x).abs() < 0.5
                    && (expected_rect.min_y - actual_rect.min_y).abs() < 0.5
                    && (expected_rect.max_y - actual_rect.max_y).abs() < 0.5,
                "{algo} page {}: bounds mismatch in={expected_rect:?} out={actual_rect:?}",
                idx + 1
            );

            if idx == 0 {
                // 0.5 in × 1200 dpi = 600 px, 1.0 in × 600 dpi = 600 px (cos 90° ceil allows +1/+2 px).
                assert!(
                    (600..=602).contains(&bm.width) && (600..=601).contains(&bm.height),
                    "{algo} 90° size: {}x{}",
                    bm.width,
                    bm.height
                );
            }

            // Original black corner sits around normalized (0.125, 0.875); opposite is (0.875, 0.125).
            let black_pt = map_pt(in_m, 0.125, 0.875);
            let white_pt = map_pt(in_m, 0.875, 0.125);
            assert!(
                patch_black(&bm, out_m, black_pt) >= 20,
                "{algo} page {}: black corner lost/flipped",
                idx + 1
            );
            assert_eq!(
                patch_black(&bm, out_m, white_pt),
                0,
                "{algo} page {}: opposite corner should stay white",
                idx + 1
            );
        }

        let again = load(&output).unwrap();
        let re = scan(&again, &ScanOptions::from_settings(&s), |_, _| {}).unwrap();
        assert_eq!((re.counts.resize, re.already_ok), (0, 4), "{algo}: re-scan should be clean: {re:?}");
    }
}

#[test]
fn rotated_grayscale_split_keeps_residue_in_original_ctm() {
    use flate2::{write::ZlibEncoder, Compression};
    use lopdf::content::Content;
    use std::io::Write;

    let input = tmp("rotated_gray_split.pdf");
    let output = tmp("Processed_rotated_gray_split.pdf");
    let (w, h) = (120usize, 60usize);
    let mut px = vec![255u8; w * h];
    for y in 0..h {
        for x in 0..w {
            if x < 30 && y < 15 {
                px[y * w + x] = 0;
            } else if x >= 90 && y >= 45 {
                px[y * w + x] = 140;
            }
        }
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&px).unwrap();

    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 8,
            "ColorSpace" => "DeviceGray", "Filter" => "FlateDecode",
        },
        enc.finish().unwrap(),
    ));
    let c = doc.add_object(Stream::new(Dictionary::new(), b"q 62.3538 36 -18 31.1769 150 150 cm /ImG Do Q".to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "ImG" => im } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "Xerox Nuvera".into(), x: 1200.0, y: 600.0 }];
    s.grayscale = true;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 1, "{sum:?}");

    let out = Document::load(&output).unwrap();
    let pid = *out.get_pages().values().next().unwrap();
    let ops = Content::decode(&out.get_page_content(pid)).unwrap().operations;
    let mut seq = Vec::new();
    for op in &ops {
        if op.operator == "cm" {
            seq.push("cm".to_string());
        } else if op.operator == "g" {
            seq.push("g".to_string());
        } else if op.operator == "Do" {
            seq.push(format!("Do:{}", String::from_utf8_lossy(op.operands[0].as_name().unwrap())));
        }
    }
    assert_eq!(seq, vec!["cm", "Do:JBJ_ImG_gray_1", "cm", "g", "Do:JBJ_ImG_1"], "{seq:?}");

    let xo = out.get_dictionary(pid).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let gray_res = out.dereference(xo.get(b"JBJ_ImG_gray_1").unwrap()).unwrap().1.as_stream().unwrap();
    assert_eq!(gray_res.dict.get(b"Width").unwrap().as_i64().unwrap(), 120);
    assert_eq!(gray_res.dict.get(b"Height").unwrap().as_i64().unwrap(), 60);
    assert_eq!(gray_res.dict.get(b"BitsPerComponent").unwrap().as_i64().unwrap(), 8);
    let mask = out.dereference(xo.get(b"JBJ_ImG_1").unwrap()).unwrap().1.as_stream().unwrap();
    assert!(mask.dict.get(b"ImageMask").unwrap().as_bool().unwrap());
}

#[test]
fn shared_form_bleed_and_inside_trim_preserves_inside_draw() {
    for inside_already_ok in [false, true] {
        let input = tmp(&format!("shared_form_bleed_{inside_already_ok}.pdf"));
        let output = tmp(&format!("Processed_shared_form_bleed_{inside_already_ok}.pdf"));
        let mut doc = Document::with_version("1.6");
        let pages = doc.new_object_id();
        let im = doc.add_object(checker_600());
        let form = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
            },
            b"q 36 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
        ));
        let mk_page = |doc: &mut Document, body: String| {
            let c = doc.add_object(Stream::new(Dictionary::new(), body.into_bytes()));
            doc.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages, "Contents" => c,
                "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
                "TrimBox" => vec![20.into(), 20.into(), 380.into(), 380.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "Fm" => form } },
            })
        };
        // Page 1 places the form completely outside TrimBox (x in [-40, -4]); Page 2 keeps it inside.
        let p1 = mk_page(&mut doc, "q 1 0 0 1 -40 100 cm /Fm Do Q".into());
        let scale_ok = 600.0 / 812.8 * 72.0 / 36.0;
        let p2_body = if inside_already_ok {
            format!("q {scale_ok:.6} 0 0 {scale_ok:.6} 100 100 cm /Fm Do Q")
        } else {
            "q 1 0 0 1 100 100 cm /Fm Do Q".to_string()
        };
        let p2 = mk_page(&mut doc, p2_body);
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        doc.save(&input).unwrap();

        let s = settings(false);
        let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!(sum.removed, 1, "case={inside_already_ok}: {sum:?}");
        assert_eq!(sum.resampled, usize::from(!inside_already_ok), "case={inside_already_ok}: {sum:?}");

        let again = load(&output).unwrap();
        let re = scan(&again, &ScanOptions::from_settings(&s), |_, _| {}).unwrap();
        assert_eq!((re.counts.remove, re.counts.resize, re.already_ok), (0, 0, 1), "case={inside_already_ok}: {re:?}");
    }
}

#[test]
fn shared_form_with_incompatible_scales_and_rotations_clones_per_variant() {
    let input = tmp("shared_form_variants.pdf");
    let output = tmp("Processed_shared_form_variants.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let (w, h) = (600usize, 300usize);
    let row = w.div_ceil(8);
    let mut data = vec![0xFFu8; row * h];
    for y in 0..h {
        for x in 0..w {
            if (x / 6 + y / 6) % 2 == 0 {
                data[y * row + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        data,
    ));
    let form = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 72.into(), 36.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        },
        b"q 72 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
    ));
    let mk_page = |doc: &mut Document, body: &str| {
        let c = doc.add_object(Stream::new(Dictionary::new(), body.as_bytes().to_vec()));
        doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c,
            "MediaBox" => vec![0.into(), 0.into(), 500.into(), 500.into()],
            "TrimBox" => vec![10.into(), 10.into(), 490.into(), 490.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Fm" => form } },
        })
    };
    let p1 = mk_page(&mut doc, "q 1 0 0 1 50 50 cm /Fm Do Q q 1 0 0 1 50 150 cm /Fm Do Q");
    let p2 = mk_page(&mut doc, "q 2 0 0 2 50 50 cm /Fm Do Q");
    let p3 = mk_page(&mut doc, "q 0 1 -1 0 200 50 cm /Fm Do Q");
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into(), p3.into()], "Count" => 3 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "Xerox Nuvera".into(), x: 1200.0, y: 600.0 }];
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum.resampled, sum.shared), (3, 1), "{sum:?}");

    let again = load(&output).unwrap();
    let re = scan(&again, &ScanOptions::from_settings(&s), |_, _| {}).unwrap();
    assert_eq!((re.counts.resize, re.already_ok), (0, 4), "all 4 form draws should match Nuvera 1200x600: {re:?}");
}

#[test]
fn nested_shared_form_chain_clones_diverging_ancestors_and_protects_annotations() {
    let input = tmp("nested_form_chain_annot.pdf");
    let output = tmp("Processed_nested_form_chain_annot.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let inner = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        },
        b"q 36 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
    ));
    let outer = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Fi" => inner } },
        },
        b"/Fi Do".to_vec(),
    ));
    let annot = doc.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Stamp",
        "Rect" => vec![0.into(), 0.into(), 36.into(), 36.into()],
        "AP" => dictionary! { "N" => outer },
    });
    let c1 = doc.add_object(Stream::new(Dictionary::new(), b"q 1 0 0 1 50 50 cm /Outer Do Q".to_vec()));
    let c2 = doc.add_object(Stream::new(Dictionary::new(), b"q 2 0 0 2 50 50 cm /Outer Do Q".to_vec()));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c1,
        "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Outer" => outer } },
        "Annots" => vec![annot.into()],
    });
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c2,
        "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Outer" => outer } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let s = settings(false);
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 2, "{sum:?}");

    let out = Document::load(&output).unwrap();
    let again = load(&output).unwrap();
    let re = scan(&again, &ScanOptions::from_settings(&s), |_, _| {}).unwrap();
    assert_eq!((re.counts.resize, re.already_ok), (0, 2), "{re:?}");

    // Verify annotation's /AP /N Form still points to intact 600×600 bitmap via untouched Fi.
    let out_p1 = *out.get_pages().values().next().unwrap();
    let ann_ref = out.get_dictionary(out_p1).unwrap().get(b"Annots").unwrap().as_array().unwrap()[0].clone();
    let ann = out.dereference(&ann_ref).unwrap().1.as_dict().unwrap();
    let ap_n = out.dereference(ann.get(b"AP").unwrap().as_dict().unwrap().get(b"N").unwrap()).unwrap().1.as_stream().unwrap();
    let ap_xo = out.dereference(ap_n.dict.get(b"Resources").unwrap()).unwrap().1.as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let ap_inner = out.dereference(ap_xo.get(b"Fi").unwrap()).unwrap().1.as_stream().unwrap();
    let ap_inner_xo = out.dereference(ap_inner.dict.get(b"Resources").unwrap()).unwrap().1.as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let ap_im = out.dereference(ap_inner_xo.get(b"Im0").unwrap()).unwrap().1.as_stream().unwrap();
    assert_eq!(ap_im.dict.get(b"Width").unwrap().as_i64().unwrap(), 600, "annotation image must stay untouched");
}

#[test]
fn debug_folder_sanitizes_xobject_names_and_cleans_stale_tiffs() {
    let input = tmp("dbg_sanitize_in.pdf");
    let output = tmp("Processed_dbg_sanitize.pdf");
    let dbg_dir = tmp("Processed_dbg_sanitize_jbj_debug");
    let _ = std::fs::remove_dir_all(&dbg_dir);
    std::fs::create_dir_all(&dbg_dir).unwrap();
    std::fs::write(dbg_dir.join("Page_99_old.tiff"), b"stale").unwrap();
    std::fs::write(dbg_dir.join("notes.txt"), b"keep me").unwrap();

    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let evil_name = "Im/../../evil:CON";
    let content_bytes = lopdf::content::Content {
        operations: vec![
            lopdf::content::Operation::new("q", vec![]),
            lopdf::content::Operation::new("cm", vec![36.into(), 0.into(), 0.into(), 36.into(), 100.into(), 100.into()]),
            lopdf::content::Operation::new("Do", vec![Object::Name(evil_name.as_bytes().to_vec())]),
            lopdf::content::Operation::new("Q", vec![]),
        ],
    }
    .encode()
    .unwrap();
    let c = doc.add_object(Stream::new(Dictionary::new(), content_bytes));
    let mut xo = Dictionary::new();
    xo.set(evil_name, im);
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
        "Resources" => dictionary! { "XObject" => xo },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(true);
    s.algorithm = "mitchell".into();
    let sum = run(JobInput { input, output, settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 1, "{sum:?}");
    assert!(!dbg_dir.join("Page_99_old.tiff").exists(), "stale tiff must be cleaned");
    assert_eq!(std::fs::read(dbg_dir.join("notes.txt")).unwrap(), b"keep me");

    let names: Vec<String> = std::fs::read_dir(&dbg_dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n == "Page_1_Im_.._.._evil_CON.tiff" || n == "Page_1_Im_______evil_CON.tiff"), "{names:?}");
    assert!(names.iter().any(|n| n.ends_with(".blur_risk.tif")), "{names:?}");
}

#[test]
fn cancel_stops_mid_scan_and_mid_resample() {
    let input = tmp("cancel_mid.pdf");
    sample(&input);
    let mut s = settings(false);
    s.algorithm = "mitchell".into();

    for target_phase in ["find", "resample"] {
        let output = tmp(&format!("Processed_cancel_{target_phase}.pdf"));
        let _ = std::fs::remove_file(&output);
        let cancel = AtomicBool::new(false);
        let err = run(
            JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false },
            &cancel,
            &Log::none(),
            &|p| {
                if p.phase == target_phase {
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            },
        )
        .unwrap_err();
        assert!(matches!(err, JobError::Cancelled), "phase={target_phase}: {err:?}");
        assert!(!output.exists(), "cancelled job in {target_phase} must not leave output");
    }
}

#[test]
fn colored_stencil_mask_is_not_counted_as_recolored_or_device_gray() {
    let input = tmp("colored_stencil_counts.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let row = 600usize.div_ceil(8);
    let mut bits = vec![0xFFu8; row * 600];
    for y in 0..600 {
        for x in 0..600 {
            if (x / 6 + y / 6) % 2 == 0 {
                bits[y * row + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    let mk_black = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "ImageMask" => true },
        bits.clone(),
    ));
    let mk_red = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "ImageMask" => true },
        bits,
    ));
    // Two 1200 dpi stencils inside trim box: one filled with CMYK black, one with RGB red.
    let c = doc.add_object(Stream::new(
        Dictionary::new(),
        b"q 0 0 0 1 k 36 0 0 36 40 40 cm /MkBlack Do Q q 1 0 0 rg 36 0 0 36 120 40 cm /MkRed Do Q".to_vec(),
    ));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "MkBlack" => mk_black, "MkRed" => mk_red } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    for (tag, enable_resize, rewrite_black, device_gray, exp_resampled, exp_recolored, exp_gray) in [
        ("resize_recolor", true, true, false, 2, 1, 0),
        ("resize_gray", true, false, true, 2, 0, 1),
        ("inplace_recolor", false, true, false, 0, 1, 0),
        ("inplace_gray", false, false, true, 0, 0, 1),
    ] {
        let output = tmp(&format!("Processed_stencil_{tag}.pdf"));
        let mut s = settings(false);
        s.enable_resize = enable_resize;
        s.rewrite_black = rewrite_black;
        s.mask_black_level = if rewrite_black { 0.7 } else { 1.0 };
        s.device_gray = device_gray;
        let sum = run(JobInput { input: input.clone(), output, settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!(
            (sum.resampled, sum.recolored, sum.device_gray),
            (exp_resampled, exp_recolored, exp_gray),
            "{tag}: {sum:?}"
        );
    }
}

fn checker_bits(w: usize, h: usize) -> Vec<u8> {
    let row = w.div_ceil(8);
    let mut d = vec![0xFFu8; row * h];
    for y in 0..h {
        for x in 0..w {
            if (x / 6 + y / 6) % 2 == 0 {
                d[y * row + x / 8] &= !(0x80 >> (x % 8));
            }
        }
    }
    d
}

fn one_page(doc: &mut Document, content: &[u8], resources: Dictionary) {
    let pages = doc.new_object_id();
    let c = doc.add_object(Stream::new(Dictionary::new(), content.to_vec()));
    let p = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => resources,
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
}

/// Only the replaced `Do` changes: a filtered inline image (which lopdf cannot parse and used
/// to drop) and the exact numbers of the page text stay byte-for-byte as they were.
#[test]
fn inline_image_and_page_text_survive_the_rewrite() {
    let input = tmp("inline_in.pdf");
    let output = tmp("Processed_inline_in.pdf");
    let mut doc = Document::with_version("1.6");
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        checker_bits(600, 600),
    ));
    let before = b"BT 12345.678901 200.123456 Td (a) Tj ET\nq 8 0 0 8 20 20 cm BI /W 4 /H 4 /BPC 1 /IM true /F /AHx ID 00FF00FF> EI Q\n";
    let mut content = before.to_vec();
    content.extend_from_slice(b"q 36 0 0 36 50 50 cm /Im0 Do Q\n% end");
    one_page(&mut doc, &content, dictionary! { "XObject" => dictionary! { "Im0" => im } });
    doc.save(&input).unwrap();

    let s = settings(false);
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 1, "{sum:?}");
    assert_eq!(sum.inline_images, 1, "{sum:?}");
    let out = Document::load(&output).unwrap();
    let page_id = *out.get_pages().get(&1).unwrap();
    let text = out.get_page_content(page_id);
    assert!(text.starts_with(before), "{}", String::from_utf8_lossy(&text));
    let text = String::from_utf8_lossy(&text);
    assert!(text.contains("q 36 0 0 36 50 50 cm  q ") && text.contains(" Do Q  Q\n% end"), "{text}");
    assert!(!text.contains("/Im0 Do"), "{text}");
}

/// A stencil inside a form takes the fill of whoever draws the form: drawn once with the
/// default black and once with a spot colour, only the black draw gets the K value, and the
/// two draws end up in two different forms.
#[test]
fn stencil_in_form_keeps_callers_spot_colour() {
    let input = tmp("spot_form_in.pdf");
    let output = tmp("Processed_spot_form_in.pdf");
    let mut doc = Document::with_version("1.6");
    let mk = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "ImageMask" => true },
        checker_bits(600, 600),
    ));
    let form = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
                      "Resources" => dictionary! { "XObject" => dictionary! { "Mk" => mk } } },
        b"q 36 0 0 36 0 0 cm /Mk Do Q".to_vec(),
    ));
    let tint = doc.add_object(dictionary! {
        "FunctionType" => 2, "Domain" => vec![0.into(), 1.into()], "N" => 1,
        "C0" => vec![0.into(), 0.into(), 0.into(), 0.into()], "C1" => vec![0.into(), 1.into(), 1.into(), 0.into()],
    });
    let spot = Object::Array(vec![Object::Name(b"Separation".to_vec()), Object::Name(b"PANTONE 185 C".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), tint.into()]);
    one_page(
        &mut doc,
        b"q 1 0 0 1 40 40 cm /Fm Do Q q /CS0 cs 1 scn 1 0 0 1 150 40 cm /Fm Do Q",
        dictionary! { "XObject" => dictionary! { "Fm" => form }, "ColorSpace" => dictionary! { "CS0" => spot } },
    );
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.rewrite_black = true;
    s.mask_black_level = 0.7;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum.resampled, sum.shared, sum.recolored), (2, 0, 1), "{sum:?}");

    let out = Document::load(&output).unwrap();
    let forms: Vec<String> = out
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter(|st| st.dict.get(b"Subtype").ok().and_then(|x| x.as_name().ok()) == Some(b"Form"))
        .map(|st| String::from_utf8_lossy(&st.decompressed_content().unwrap_or_else(|_| st.content.clone())).into_owned())
        .collect();
    assert_eq!(forms.len(), 2, "{forms:?}");
    assert_eq!(forms.iter().filter(|f| f.contains("0.3 g")).count(), 1, "{forms:?}");
    assert!(forms.iter().all(|f| f.contains("/JBJ_Mk_")), "{forms:?}");
    let page_id = *out.get_pages().get(&1).unwrap();
    let page = String::from_utf8_lossy(&out.get_page_content(page_id)).into_owned();
    assert!(page.contains("/CS0 cs 1 scn"), "spot setter untouched: {page}");
}

/// Prepress fail-fast rule: any unreadable page content, corrupt Flate stream, corrupt Form
/// stream, or corrupt/truncated bitmap stream (even if already at printer DPI) stops the entire
/// job naming the offending page and writes no output PDF.
#[test]
fn unreadable_page_left_untouched_corrupt_image_stops_job() {
    // page 2's content (and every stream it reaches) must come out byte for byte as it was
    let assert_page2_untouched = |input: &PathBuf, output: &PathBuf| {
        let (a, b) = (Document::load(input).unwrap(), Document::load(output).unwrap());
        let raw = |d: &Document| -> Vec<Vec<u8>> {
            let pid = *d.get_pages().get(&2).unwrap();
            let page = d.get_dictionary(pid).unwrap();
            let mut out = vec![d.dereference(page.get(b"Contents").unwrap()).unwrap().1.as_stream().unwrap().content.clone()];
            if let Ok(xo) = page.get(b"Resources").and_then(|r| d.dereference(r)).and_then(|(_, r)| r.as_dict()).and_then(|r| r.get(b"XObject")).and_then(|x| d.dereference(x)).and_then(|(_, x)| x.as_dict()) {
                for (_, v) in xo.iter() {
                    out.push(d.dereference(v).unwrap().1.as_stream().unwrap().content.clone());
                }
            }
            out
        };
        assert_eq!(raw(&a), raw(&b), "page 2 must stay as it was");
    };

    let build_two_page = |tag: &str, p2_stream: Stream, p2_xo: Dictionary| -> PathBuf {
        let input = tmp(&format!("failfast_{tag}.pdf"));
        let mut doc = Document::with_version("1.6");
        let pages = doc.new_object_id();
        let im = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
            checker_bits(600, 600),
        ));
        let c1 = doc.add_object(Stream::new(Dictionary::new(), b"q 36 0 0 36 50 50 cm /Im0 Do Q".to_vec()));
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c1,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        });
        let c2 = doc.add_object(p2_stream);
        let p2 = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c2,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => p2_xo },
        });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        doc.save(&input).unwrap();
        input
    };

    let s = settings(false);

    // 1. Unclosed literal string in Page 2 /Contents.
    {
        let input = build_two_page(
            "syntax",
            Stream::new(Dictionary::new(), b"q 36 0 0 36 50 50 cm (never closed /Im0 Do Q".to_vec()),
            Dictionary::new(),
        );
        let output = tmp("Processed_failfast_syntax.pdf");
        let _ = std::fs::remove_file(&output);
        let sc = scan(&load(&input).unwrap(), &ScanOptions::from_settings(&s), |_, _| {}).unwrap();
        assert_eq!(sc.unreadable_pages, vec![2]);
        let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!((sum.unreadable_pages.clone(), sum.resampled), (vec![2], 1), "page 1 processed, page 2 left: {sum:?}");
        assert_page2_untouched(&input, &output);
    }

    // 2. Corrupt FlateDecode stream in Page 2 /Contents (catches lopdf silent decompression bug).
    {
        let input = build_two_page(
            "flate_page",
            Stream::new(dictionary! { "Filter" => "FlateDecode" }, b"not valid zlib".to_vec()),
            Dictionary::new(),
        );
        let output = tmp("Processed_failfast_flate_page.pdf");
        let _ = std::fs::remove_file(&output);
        let sc = scan(&load(&input).unwrap(), &ScanOptions::from_settings(&s), |_, _| {}).unwrap();
        assert_eq!(sc.unreadable_pages, vec![2]);
        let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!((sum.unreadable_pages.clone(), sum.resampled), (vec![2], 1), "page 1 processed, page 2 left: {sum:?}");
        assert_page2_untouched(&input, &output);
    }

    // 3. Corrupt FlateDecode Form XObject invoked by Page 2.
    {
        let input = tmp("failfast_form.pdf");
        let output = tmp("Processed_failfast_form.pdf");
        let _ = std::fs::remove_file(&output);
        let mut doc = Document::with_version("1.6");
        let pages = doc.new_object_id();
        let im = doc.add_object(checker_600());
        let bad_form = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 50.into(), 50.into()], "Filter" => "FlateDecode" },
            b"bad form zlib stream".to_vec(),
        ));
        let c1 = doc.add_object(Stream::new(Dictionary::new(), b"q 36 0 0 36 50 50 cm /Im0 Do Q".to_vec()));
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c1,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        });
        let c2 = doc.add_object(Stream::new(Dictionary::new(), b"q 1 0 0 1 20 20 cm /FmBad Do Q".to_vec()));
        let p2 = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c2,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "FmBad" => bad_form } },
        });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        doc.save(&input).unwrap();

        let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!((sum.unreadable_pages.clone(), sum.resampled), (vec![2], 1), "{sum:?}");
        assert_page2_untouched(&input, &output);
    }

    // 3b. An inline image with a filter JBJ does not know (its end cannot be found): the page is
    //     left as it is, with the conformance check on (the page is not verified, not changed).
    {
        let input = build_two_page(
            "inline_filter",
            Stream::new(Dictionary::new(), b"q 10 0 0 10 50 50 cm BI /W 8 /H 8 /BPC 1 /CS /G /F /JBIG2Decode ID \x01\x02\x03 EI Q".to_vec()),
            Dictionary::new(),
        );
        let output = tmp("Processed_failfast_inline_filter.pdf");
        let _ = std::fs::remove_file(&output);
        let s2 = Settings { conformance_check: true, ..s.clone() };
        let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s2, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
        assert_eq!((sum.unreadable_pages.clone(), sum.resampled, sum.verified_pages), (vec![2], 1, 1), "{sum:?}");
        assert_page2_untouched(&input, &output);
    }

    // 4. Truncated 1-bit bitmap on Page 2: tested both when needing resize (600 dpi) and when already at printer DPI (no work queued).
    for (tag, pt) in [("trunc_resize", 72.0_f64), ("trunc_already_ok", 600.0 / 812.8 * 72.0)] {
        let input = tmp(&format!("failfast_{tag}.pdf"));
        let output = tmp(&format!("Processed_failfast_{tag}.pdf"));
        let _ = std::fs::remove_file(&output);
        let mut doc = Document::with_version("1.6");
        let pages = doc.new_object_id();
        let im_ok = doc.add_object(checker_600());
        let im_bad = doc.add_object(Stream::new(
            dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
            vec![0u8; 5],
        ));
        let c1 = doc.add_object(Stream::new(Dictionary::new(), b"q 36 0 0 36 50 50 cm /Im0 Do Q".to_vec()));
        let p1 = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c1,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im_ok } },
        });
        let c2 = doc.add_object(Stream::new(Dictionary::new(), format!("q {pt} 0 0 {pt} 50 50 cm /ImBad Do Q").into_bytes()));
        let p2 = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c2,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "ImBad" => im_bad } },
        });
        doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
        let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", cat);
        doc.save(&input).unwrap();

        let res = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {});
        assert!(matches!(res, Err(JobError::Failed("image", ref d)) if d.contains("page 2")), "{tag}: {res:?}");
        assert!(!output.exists());
    }
}

/// Unsupported 1-bit image (JBIG2Decode) on Page 2 leaves the entire Page 2 — including its
/// contents, resources, shared Form /Fm0 and shared Image /Im0 — byte-for-byte identical,
/// while Page 1 clones and resamples/converts its own draw to DeviceGray.
#[test]
fn unsupported_1bit_leaves_entire_page_byte_identical_even_with_shared_forms_and_xobjects() {
    let input = tmp("untouched_1bit_shared.pdf");
    let output = tmp("Processed_untouched_1bit_shared.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();

    // Valid 1-bit bitmap over CMYK: Indexed palette paper / K only, 600 pixels = 75 bytes/row.
    let cmyk_row = 75usize;
    let im0_stream = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 600, "Height" => 600, "BitsPerComponent" => 1,
            "ColorSpace" => vec![
                Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), 1.into(),
                Object::String(vec![0, 0, 0, 0, 0, 0, 0, 255], lopdf::StringFormat::Hexadecimal),
            ]
        },
        vec![0xAAu8; cmyk_row * 600],
    );
    let im0 = doc.add_object(im0_stream.clone());
    let fm0_stream = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im0 } }
        },
        b"q 36 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
    );
    let fm0 = doc.add_object(fm0_stream.clone());
    let jbig2 = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => 100, "Height" => 100, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
            "Filter" => "JBIG2Decode"
        },
        vec![0x97, 0x4A, 0x42, 0x32],
    ));

    let p1_c = doc.add_object(Stream::new(Dictionary::new(), b"q 1 0 0 1 40 40 cm /Fm0 Do Q".to_vec()));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => p1_c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Fm0" => fm0 } },
    });
    let p2_content = b"q 1 0 0 1 40 40 cm /Fm0 Do Q q 20 0 0 20 150 40 cm /Jbig2 Do Q".to_vec();
    let p2_c = doc.add_object(Stream::new(Dictionary::new(), p2_content.clone()));
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => p2_c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Fm0" => fm0, "Jbig2" => jbig2 } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.device_gray = true;
    s.enable_resize = true;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.untouched_pages, vec![2], "{sum:?}");
    assert_eq!(sum.resampled, 1, "{sum:?}");

    let out = Document::load(&output).unwrap();
    let out_pages: Vec<_> = out.get_pages().into_values().collect();

    // Page 1 cloned the Form and resampled/converted /Im0 to DeviceGray.
    let p1_text = String::from_utf8(out.get_page_content(out_pages[0])).unwrap();
    assert!(!p1_text.contains("/Fm0 Do"), "Page 1 must invoke cloned form: {p1_text}");
    let p1_xo = out.get_dictionary(out_pages[0]).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let cloned_fm_name = p1_xo.iter().find_map(|(k, _)| (k != b"Fm0").then_some(k)).expect("cloned form");
    let cloned_fm = out.dereference(p1_xo.get(cloned_fm_name).unwrap()).unwrap().1.as_stream().unwrap();
    let cloned_fm_xo = cloned_fm.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let (_, cloned_im_ref) = cloned_fm_xo.iter().next().unwrap();
    let cloned_im = out.dereference(cloned_im_ref).unwrap().1.as_stream().unwrap();
    assert_eq!(cloned_im.dict.get(b"ColorSpace").unwrap().as_name().unwrap(), b"DeviceGray");

    // Page 2 contents, resources, shared /Fm0 and original CMYK 600×600 /Im0 are byte-for-byte untouched.
    let p2_raw_stream = out
        .dereference(out.get_dictionary(out_pages[1]).unwrap().get(b"Contents").unwrap())
        .unwrap()
        .1
        .as_stream()
        .unwrap();
    assert_eq!(p2_raw_stream.content, p2_content);
    let p2_xo = out.get_dictionary(out_pages[1]).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    assert!(p2_xo.has(b"Fm0") && p2_xo.has(b"Jbig2"));
    let p2_fm0 = out.dereference(p2_xo.get(b"Fm0").unwrap()).unwrap().1.as_stream().unwrap();
    assert_eq!(p2_fm0.content, fm0_stream.content);
    let p2_fm0_xo = p2_fm0.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let p2_im0 = out.dereference(p2_fm0_xo.get(b"Im0").unwrap()).unwrap().1.as_stream().unwrap();
    assert_eq!(p2_im0.dict.get(b"ColorSpace").unwrap().as_array().unwrap()[1].as_name().unwrap(), b"DeviceCMYK");
    assert_eq!(p2_im0.dict.get(b"Width").unwrap().as_i64().unwrap(), 600);
    assert_eq!(p2_im0.content, im0_stream.content);
}

/// Overprint protection with `Converti in DeviceGray`: draws under active fill overprint (`/op`,
/// or `/OP` when `/op` is absent) keep their CMYK / Indexed color space while still receiving
/// K-ink updates; non-overprinted draws convert to DeviceGray normally.
#[test]
fn overprint_skips_device_gray_and_keeps_color_space_with_warning() {
    let input = tmp("overprint_dg.pdf");
    let output = tmp("Processed_overprint_dg.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();

    let px = 200usize;
    let pt = px as f64 / 812.8 * 72.0; // exact 812.8 dpi (no resize needed)
    let row_bits = px.div_ceil(8);

    // 1-bit black square over CMYK: Indexed palette paper / K only (index 1 everywhere).
    // (1 bit per component in plain DeviceCMYK is 4 bits per pixel: left untouched by JBJ.)
    let im_cmyk = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => px as i64, "Height" => px as i64, "BitsPerComponent" => 1,
            "ColorSpace" => vec![
                Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceCMYK".to_vec()), 1.into(),
                Object::String(vec![0, 0, 0, 0, 0, 0, 0, 255], lopdf::StringFormat::Hexadecimal),
            ]
        },
        vec![0xFFu8; row_bits * px],
    ));

    // Shared Form drawing a 1-bit stencil mask using inherited fill.
    let mk = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => px as i64, "Height" => px as i64, "ImageMask" => true
        },
        vec![0x00u8; row_bits * px],
    ));
    let fm_shared = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), pt.into(), pt.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Mk" => mk } }
        },
        format!("q {pt} 0 0 {pt} 0 0 cm /Mk Do Q").into_bytes(),
    ));

    let content = format!(
        "q /GSoff gs {pt} 0 0 {pt} 20 20 cm /ImCmyk Do Q \
         q /GSop gs {pt} 0 0 {pt} 120 20 cm /ImCmyk Do Q \
         q 0 0 0 1 k 1 0 0 1 20 120 cm /FmShared Do Q \
         q /GSopLow gs 0 0 0 1 k 1 0 0 1 120 120 cm /FmShared Do Q"
    );
    let c = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! { "ImCmyk" => im_cmyk, "FmShared" => fm_shared },
            "ExtGState" => dictionary! {
                "GSop" => dictionary! { "Type" => "ExtGState", "OP" => true, "OPM" => 1 },
                "GSopLow" => dictionary! { "Type" => "ExtGState", "op" => true },
                "GSoff" => dictionary! { "Type" => "ExtGState", "OP" => true, "op" => false },
            }
        },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.device_gray = true;
    s.rewrite_black = true;
    s.mask_black_level = 0.85;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.overprint_skipped_dg, 2, "{sum:?}");

    let out = Document::load(&output).unwrap();
    let page_id = *out.get_pages().get(&1).unwrap();
    let page_text = String::from_utf8(out.get_page_content(page_id)).unwrap();
    let p_xo = out.get_dictionary(page_id).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();

    // Non-overprinted /ImCmyk under /GSoff became DeviceGray, while overprinted /ImCmyk under /GSop stayed DeviceCMYK.
    let mut dg_im_names = Vec::new();
    let mut cmyk_im_names = Vec::new();
    for (k, v) in p_xo.iter() {
        let st = out.dereference(v).unwrap().1.as_stream().unwrap();
        if st.dict.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) == Some(b"Image") {
            let cs = st.dict.get(b"ColorSpace").unwrap();
            match (cs.as_name().ok(), cs.as_array().ok().and_then(|a| a.get(1)).and_then(|o| o.as_name().ok())) {
                (Some(b"DeviceGray"), _) => dg_im_names.push(String::from_utf8_lossy(k).into_owned()),
                (_, Some(b"DeviceCMYK")) => cmyk_im_names.push(String::from_utf8_lossy(k).into_owned()),
                other => panic!("unexpected ColorSpace {other:?}"),
            }
        }
    }
    assert_eq!(dg_im_names.len(), 1, "{dg_im_names:?}");
    assert_eq!(cmyk_im_names.len(), 1, "{cmyk_im_names:?}");
    let gsoff_pos = page_text.find("/GSoff gs").unwrap();
    let gsop_pos = page_text.find("/GSop gs").unwrap();
    let dg_pos = page_text.find(&format!("/{} Do", dg_im_names[0])).unwrap();
    let cmyk_pos = page_text.find(&format!("/{} Do", cmyk_im_names[0])).unwrap();
    assert!(gsoff_pos < dg_pos && dg_pos < gsop_pos && gsop_pos < cmyk_pos, "{page_text}");

    // Stencil mask inside the shared Form was split into two forms:
    // non-overprinted -> DeviceGray (`0.15 g`), overprinted -> keeps CMYK (`0 0 0 0.85 k`).
    let forms: Vec<String> = out
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter(|st| st.dict.get(b"Subtype").ok().and_then(|x| x.as_name().ok()) == Some(b"Form"))
        .map(|st| {
            let raw = st.decompressed_content().unwrap_or_else(|_| st.content.clone());
            String::from_utf8_lossy(&raw).split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .collect();
    assert_eq!(forms.len(), 2, "{forms:?}");
    assert!(
        forms.iter().any(|f| f.contains("0.15 g") || f.contains("0.14999998 g")),
        "non-overprinted stencil converted to DeviceGray: {forms:?}"
    );
    assert!(forms.iter().any(|f| f.contains("0 0 0 0.85 k")), "overprinted stencil kept CMYK with K ink: {forms:?}");
}

/// Indexed over `[/Separation /Black /DeviceCMYK <fn>]` updates black tint bytes with `Inchiostro K`,
/// while spot separations like `PANTONE 185 C` are left completely untouched.
#[test]
fn indexed_black_separation_recolors_tint_and_ignores_spot() {
    let input = tmp("indexed_sep_black.pdf");
    let output = tmp("Processed_indexed_sep_black.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();

    let px = 200usize;
    let pt = px as f64 / 812.8 * 72.0; // exact 812.8 dpi
    let row = px.div_ceil(8);
    let tint = doc.add_object(dictionary! {
        "FunctionType" => 2, "Domain" => vec![0.into(), 1.into()], "N" => 1,
        "C0" => vec![0.into(), 0.into(), 0.into(), 0.into()], "C1" => vec![0.into(), 0.into(), 0.into(), 1.into()],
    });
    let cs_black = Object::Array(vec![
        Object::Name(b"Indexed".to_vec()),
        Object::Array(vec![
            Object::Name(b"Separation".to_vec()),
            Object::Name(b"Black".to_vec()),
            Object::Name(b"DeviceCMYK".to_vec()),
            tint.into(),
        ]),
        1.into(),
        Object::String(vec![255, 0], lopdf::StringFormat::Hexadecimal),
    ]);
    let tint_spot = doc.add_object(dictionary! {
        "FunctionType" => 2, "Domain" => vec![0.into(), 1.into()], "N" => 1,
        "C0" => vec![0.into(), 0.into(), 0.into(), 0.into()], "C1" => vec![0.into(), 1.into(), 1.into(), 0.into()],
    });
    let cs_spot = Object::Array(vec![
        Object::Name(b"Indexed".to_vec()),
        Object::Array(vec![
            Object::Name(b"Separation".to_vec()),
            Object::Name(b"PANTONE 185 C".to_vec()),
            Object::Name(b"DeviceCMYK".to_vec()),
            tint_spot.into(),
        ]),
        1.into(),
        Object::String(vec![255, 0], lopdf::StringFormat::Hexadecimal),
    ]);

    let im_black = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => px as i64, "Height" => px as i64, "BitsPerComponent" => 1, "ColorSpace" => cs_black },
        vec![0xAAu8; row * px],
    ));
    let im_spot = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => px as i64, "Height" => px as i64, "BitsPerComponent" => 1, "ColorSpace" => cs_spot },
        vec![0xAAu8; row * px],
    ));
    let c = doc.add_object(Stream::new(
        Dictionary::new(),
        format!("q {pt} 0 0 {pt} 20 20 cm /ImBlack Do Q q {pt} 0 0 {pt} 150 20 cm /ImSpot Do Q").into_bytes(),
    ));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "ImBlack" => im_black, "ImSpot" => im_spot } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.rewrite_black = true;
    s.mask_black_level = 0.7;
    s.device_gray = false;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.recolored, 1, "{sum:?}");

    let out = Document::load(&output).unwrap();
    let xo = out
        .get_dictionary(*out.get_pages().get(&1).unwrap())
        .unwrap()
        .get(b"Resources")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"XObject")
        .unwrap()
        .as_dict()
        .unwrap();
    let b_cs = out.dereference(xo.get(b"ImBlack").unwrap()).unwrap().1.as_stream().unwrap().dict.get(b"ColorSpace").unwrap().as_array().unwrap();
    assert_eq!(b_cs[1].as_array().unwrap()[0].as_name().unwrap(), b"Separation");
    assert_eq!(b_cs[1].as_array().unwrap()[1].as_name().unwrap(), b"Black");
    assert_eq!(b_cs[3].as_str().unwrap(), &[179, 0], "70% tint on Separation /Black");

    let s_cs = out.dereference(xo.get(b"ImSpot").unwrap()).unwrap().1.as_stream().unwrap().dict.get(b"ColorSpace").unwrap().as_array().unwrap();
    assert_eq!(s_cs[3].as_str().unwrap(), &[255, 0], "spot palette untouched");
}

/// Inherited `/Rotate 90` on an asymmetric printer (1200 × 600 dpi) swaps target X/Y pixel
/// dimensions in user space so that the rotated sheet lands at exact native press DPI.
#[test]
fn page_rotate_90_swaps_asymmetric_printer_dpi() {
    let input = tmp("page_rotate_90.pdf");
    let output = tmp("Processed_page_rotate_90.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let c = doc.add_object(Stream::new(Dictionary::new(), b"q 72 0 0 72 50 50 cm /Im0 Do Q".to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
    });
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1, "Rotate" => 90 }),
    );
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "Asym 1200x600".into(), x: 1200.0, y: 600.0 }];
    s.selected_printer = 0;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 1, "{sum:?}");

    let out = Document::load(&output).unwrap();
    let page_id = *out.get_pages().get(&1).unwrap();
    let xo = out.get_dictionary(page_id).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let (_, im_ref) = xo.iter().next().unwrap();
    let st = out.dereference(im_ref).unwrap().1.as_stream().unwrap();
    let w = st.dict.get(b"Width").unwrap().as_i64().unwrap();
    let h = st.dict.get(b"Height").unwrap().as_i64().unwrap();
    assert_eq!((w, h), (600, 1200), "user-space axes swapped for /Rotate 90");

    let again = load(&output).unwrap();
    let rescan = scan(&again, &ScanOptions::from_settings(&s), |_, _| {}).unwrap();
    assert_eq!(rescan.already_ok, 1, "{rescan:?}");
    assert!(rescan.images.is_empty(), "{rescan:?}");
}

#[test]
fn flate_dp_predictor_stream_resamples_clean() {
    use flate2::{write::ZlibEncoder, Compression};
    use std::io::Write;

    let input = tmp("flate_dp_pred.pdf");
    let output = tmp("Processed_flate_dp_pred.pdf");
    let (w, h) = (400usize, 400usize);
    let bpr = w / 8;
    let raw = checker_bits(w, h);
    let mut encoded_rows = Vec::with_capacity((bpr + 1) * h);
    let mut prev = vec![0u8; bpr];
    for y in 0..h {
        let row = &raw[y * bpr..(y + 1) * bpr];
        encoded_rows.push(2); // PNG Up predictor
        for x in 0..bpr {
            encoded_rows.push(row[x].wrapping_sub(prev[x]));
        }
        prev.copy_from_slice(row);
    }
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(&encoded_rows).unwrap();

    let mut doc = Document::with_version("1.6");
    let im = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => w as i64, "Height" => h as i64,
            "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
            "Filter" => "FlateDecode",
            "DP" => dictionary! { "Predictor" => 12, "Columns" => bpr as i64 },
        },
        enc.finish().unwrap(),
    ));
    one_page(&mut doc, b"q 48 0 0 48 50 50 cm /Im0 Do Q", dictionary! { "XObject" => dictionary! { "Im0" => im } });
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }];
    s.conformance_check = true;
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum.resampled, sum.verified_pages), (1, 1), "{sum:?}");
    let out = load(&output).unwrap();
    assert_eq!(scan(&out, &ScanOptions::from_settings(&s), |_, _| {}).unwrap().already_ok, 1);
}

#[test]
fn grayscale_skips_continuous_photo_and_applies_blacks_with_overprint() {
    let input = tmp("gray_blacks_overprint.pdf");
    let output = tmp("Processed_gray_blacks_overprint.pdf");
    let (w, h) = (300usize, 300usize);
    // Continuous-tone photo (smooth 20..=219 gradient + tiny 0..=4 noise) -> must be ignored
    let photo_px: Vec<u8> = (0..w * h).map(|i| if i < 200 { (i % 5) as u8 } else { 20 + ((i * 7) % 200) as u8 }).collect();
    // Line-art grayscale with a large solid black 0 block (>= 1200 px for holes) + midtone paper
    let mut line_px = vec![255u8; w * h];
    for y in 40..200 {
        for x in 40..200 {
            line_px[y * w + x] = 0;
        }
    }
    for y in 220..260 {
        for x in 40..200 {
            line_px[y * w + x] = 160;
        }
    }

    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let calgray = Object::Array(vec![
        Object::Name(b"CalGray".to_vec()),
        dictionary! { "WhitePoint" => vec![1.into(), 1.into(), 1.into()] }.into(),
    ]);
    let gs_op = doc.add_object(dictionary! { "Type" => "ExtGState", "op" => true });
    let photo = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray" },
        photo_px.clone(),
    ));
    let line_norm = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 8, "ColorSpace" => calgray.clone() },
        line_px.clone(),
    ));
    // in overprint: a DeviceGray one is split (line art in K, overprint kept), a calibrated one
    // is left as it is (line art in DeviceCMYK over a CIE residue would be two renderings)
    let line_op = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 8, "ColorSpace" => "DeviceGray" },
        line_px.clone(),
    ));
    let line_op_cal = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 8, "ColorSpace" => calgray },
        line_px,
    ));
    let c = doc.add_object(Stream::new(
        Dictionary::new(),
        b"q 36 0 0 36 20 20 cm /Ph Do Q q 36 0 0 36 80 20 cm /Norm Do Q q /GSop gs 36 0 0 36 160 20 cm /Op Do Q q /GSop gs 36 0 0 36 240 20 cm /OpCal Do Q".to_vec(),
    ));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 400.into(), 400.into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! { "Ph" => photo, "Norm" => line_norm, "Op" => line_op, "OpCal" => line_op_cal },
            "ExtGState" => dictionary! { "GSop" => gs_op },
        },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }];
    s.grayscale = true;
    s.lighten_solid_blacks = true;
    s.black_coverage = 0.85;
    s.rewrite_black = true;
    s.mask_black_level = 0.8;
    s.device_gray = true;
    s.conformance_check = true;

    let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 2, "only the 2 line-art images, photo skipped: {sum:?}");
    assert_eq!(sum.lightened, 2, "{sum:?}");
    assert_eq!(sum.recolored, 2, "{sum:?}");
    assert_eq!(sum.device_gray, 1, "only non-overprint residue becomes DeviceGray: {sum:?}");
    assert_eq!(sum.overprint_skipped_dg, 1, "{sum:?}");
    assert_eq!(sum.verified_pages, 1, "{sum:?}");

    let out = Document::load(&output).unwrap();
    let pid = *out.get_pages().values().next().unwrap();
    let stream_text = String::from_utf8_lossy(&out.get_page_content(pid)).into_owned();
    let g = jbj_lib::pdf::content::fmt_num(f64::from(1.0 - s.mask_black_level));
    let k = jbj_lib::pdf::content::fmt_num(f64::from(s.mask_black_level));
    assert!(stream_text.contains(&format!("{g} g /JBJ_Norm_1 Do")), "{stream_text}");
    assert!(stream_text.contains(&format!("0 0 0 {k} k /JBJ_Op_1 Do")), "{stream_text}");
    assert!(stream_text.contains("/OpCal Do") && !stream_text.contains("JBJ_OpCal"), "calibrated gray in overprint untouched: {stream_text}");
    let opts = jbj_lib::pdf::scan::ScanOptions { res_x: 1200.0, res_y: 1200.0, enable_resize: true, remove_outside_trim: true, grayscale: true, lighten_solid_blacks: true, rewrite_black: true, device_gray: true, jbig2: false };
    let scanned = jbj_lib::pdf::scan::scan(&jbj_lib::pdf::scan::load(&input).unwrap(), &opts, |_, _| {}).unwrap();
    assert_eq!(scanned.calibrated_gray_overprint, 1);
}

#[test]
fn copydot_out_of_range_ratio_falls_back_to_mitchell_and_logs() {
    let dir = tmp("copydot_fallback_dir");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("fallback.pdf");
    let output = dir.join("Processed_fallback.pdf");
    let log_dir = dir.join("logs");

    let (w, h) = (2500i64, 2500i64);
    let mut doc = Document::with_version("1.6");
    let im = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image",
            "Width" => w, "Height" => h,
            "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray",
        },
        vec![0u8; (w as usize).div_ceil(8) * h as usize],
    ));
    // 2500 px placed on 0.036×0.036 pt (0.0005 in) -> 5,000,000 dpi; ratio to 300 dpi is outside Copydot's numeric range
    one_page(&mut doc, b"q 0.036 0 0 0.036 100 100 cm /Im0 Do Q", dictionary! { "XObject" => dictionary! { "Im0" => im } });
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "300".into(), x: 300.0, y: 300.0 }];
    s.algorithm = "copydot".into();
    let log = Log::open(Some(&log_dir), false);
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &log, &|_| {}).unwrap();
    assert_eq!(sum.resampled, 1, "{sum:?}");
    assert_eq!(sum.copydot_fallbacks, 1, "{sum:?}");

    let log_text = std::fs::read_to_string(log_dir.join("jbj.log")).unwrap();
    assert!(log_text.contains("area coverage ratio out of range"), "{log_text}");
    assert!(log_text.contains("Mitchell"), "{log_text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn digital_signature_detected_only_when_signed() {
    let mut plain = Document::with_version("1.6");
    let im = plain.add_object(checker_600());
    one_page(&mut plain, b"q 36 0 0 36 100 100 cm /Im0 Do Q", dictionary! { "XObject" => dictionary! { "Im0" => im } });
    let o = ScanOptions::from_settings(&settings(false));
    assert!(!scan(&plain, &o, |_, _| {}).unwrap().has_signature);

    // Unsigned blank signature widget (/FT /Sig without /V) must NOT trigger a warning.
    let mut unsigned = plain.clone();
    let blank_field = unsigned.add_object(dictionary! { "Type" => "Annot", "Subtype" => "Widget", "FT" => "Sig", "T" => "SigBlank" });
    let cat_id = unsigned.trailer.get(b"Root").unwrap().as_reference().unwrap();
    unsigned.get_dictionary_mut(cat_id).unwrap().set("AcroForm", dictionary! { "Fields" => vec![blank_field.into()] });
    assert!(!scan(&unsigned, &o, |_, _| {}).unwrap().has_signature);

    // Signed document with /Type /Sig + /ByteRange + /Contents.
    let input = tmp("signed.pdf");
    let output = tmp("Processed_signed.pdf");
    let mut signed = plain;
    let sig_val = signed.add_object(dictionary! {
        "Type" => "Sig",
        "Filter" => "Adobe.PPKLite",
        "SubFilter" => "adbe.pkcs7.detached",
        "ByteRange" => vec![0.into(), 100.into(), 200.into(), 300.into()],
        "Contents" => Object::String(vec![0u8; 8], lopdf::StringFormat::Hexadecimal),
    });
    let sig_field = signed.add_object(dictionary! {
        "Type" => "Annot", "Subtype" => "Widget", "FT" => "Sig", "T" => "Sig1", "V" => sig_val,
    });
    let cat_id = signed.trailer.get(b"Root").unwrap().as_reference().unwrap();
    signed.get_dictionary_mut(cat_id).unwrap().set("AcroForm", dictionary! { "Fields" => vec![sig_field.into()], "SigFlags" => 3 });
    signed.save(&input).unwrap();

    let s_scan = scan(&load(&input).unwrap(), &o, |_, _| {}).unwrap();
    assert!(s_scan.has_signature);
    let sum = run(JobInput { input, output, settings: &settings(false), copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert!(sum.has_signature, "{sum:?}");
}

#[test]
fn summary_captures_black_level_percent_and_special_bitmaps() {
    let input = tmp("summary_black_special.pdf");
    let output = tmp("Processed_summary_black_special.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let stencil = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 300, "Height" => 300, "ImageMask" => true },
        vec![0u8; (300 / 8 + 1) * 300],
    ));
    let t3_im = doc.add_object(checker_600());
    let font = type3_font(&mut doc, b"1000 0 0 0 1000 1000 d1 q 1000 0 0 1000 0 0 cm /ImT3 Do Q");
    let c = doc.add_object(Stream::new(
        Dictionary::new(),
        b"q 36 0 0 36 20 20 cm 0 0 0 1 k /Mk Do Q BT /F1 36 Tf 100 100 Td (a) Tj ET".to_vec(),
    ));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! {
            "XObject" => dictionary! { "Mk" => stencil, "ImT3" => t3_im },
            "Font" => dictionary! { "F1" => font },
        },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }];
    s.rewrite_black = true;
    s.mask_black_level = 0.83;
    let sum = run(JobInput { input, output, settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 1, "{sum:?}");
    assert_eq!(sum.recolored, 1, "{sum:?}");
    assert_eq!(sum.black_level_percent, 83, "{sum:?}");
    assert_eq!(sum.special_bitmaps, 1, "{sum:?}");
}

#[test]
fn tiling_pattern_shared_with_untouched_page_clones_cleanly() {
    let input = tmp("shared_pat_untouched.pdf");
    let output = tmp("Processed_shared_pat_untouched.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    // 300×300 px at 36×36 pt = 600 dpi; target 1200 dpi -> 600×600 px
    let pat_im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 300, "Height" => 300, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        vec![0x55u8; (300 / 8 + 1) * 300],
    ));
    let pat = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "Pattern", "PatternType" => 1, "PaintType" => 1, "TilingType" => 1,
            "BBox" => vec![0.into(), 0.into(), 36.into(), 36.into()],
            "XStep" => 36, "YStep" => 36,
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => pat_im } },
        },
        b"q 36 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
    ));
    let jbig2 = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => 300, "Height" => 300,
            "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray", "Filter" => "JBIG2Decode",
        },
        vec![0x00u8; 16],
    ));
    let c1_bytes = b"/Pattern cs /Pat1 scn 20 20 80 80 re f".to_vec();
    let c2_bytes = b"q 36 0 0 36 10 10 cm /Jb Do Q /Pattern cs /Pat1 scn 100 100 60 60 re f".to_vec();
    let c1 = doc.add_object(Stream::new(Dictionary::new(), c1_bytes));
    let c2 = doc.add_object(Stream::new(Dictionary::new(), c2_bytes.clone()));
    let p1 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c1,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "Pattern" => dictionary! { "Pat1" => pat } },
    });
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c2,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! {
            "Pattern" => dictionary! { "Pat1" => pat },
            "XObject" => dictionary! { "Jb" => jbig2 },
        },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into()], "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }];
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.resampled, 1, "{sum:?}");
    assert_eq!(sum.untouched_pages, vec![2], "{sum:?}");

    let out = Document::load(&output).unwrap();
    let out_pages: Vec<_> = out.get_pages().into_values().collect();
    // Page 1 gets a cloned pattern with a 600×600 bitmap
    let p1_res = out.get_page_resources(out_pages[0]).unwrap().0.unwrap();
    let p1_pats = p1_res.get(b"Pattern").unwrap().as_dict().unwrap();
    let (_, p1_pat_ref) = p1_pats.iter().next().unwrap();
    let p1_pat_id = p1_pat_ref.as_reference().unwrap();
    let p1_pat = out.get_object(p1_pat_id).unwrap().as_stream().unwrap();
    let p1_xo = p1_pat.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    let (_, p1_im_ref) = p1_xo.iter().next().unwrap();
    let p1_im = out.get_object(p1_im_ref.as_reference().unwrap()).unwrap().as_stream().unwrap();
    assert_eq!(p1_im.dict.get(b"Width").unwrap().as_i64().unwrap(), 600);

    // Page 2 is byte-for-byte untouched and its Pat1 still draws the untouched 300×300 original bitmap
    let p2_cid = out.get_dictionary(out_pages[1]).unwrap().get(b"Contents").unwrap().as_reference().unwrap();
    assert_eq!(out.get_object(p2_cid).unwrap().as_stream().unwrap().content, c2_bytes);
    let p2_res = out.get_page_resources(out_pages[1]).unwrap().0.unwrap();
    let p2_pat_id = p2_res.get(b"Pattern").unwrap().as_dict().unwrap().get(b"Pat1").unwrap().as_reference().unwrap();
    assert_ne!(p1_pat_id, p2_pat_id);
    let p2_pat = out.get_object(p2_pat_id).unwrap().as_stream().unwrap();
    let p2_im_ref = p2_pat.dict.get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap().get(b"Im0").unwrap().as_reference().unwrap();
    let p2_im = out.get_object(p2_im_ref).unwrap().as_stream().unwrap();
    assert_eq!(p2_im.dict.get(b"Width").unwrap().as_i64().unwrap(), 300);
}

/// A minimal ICC profile with one `kTRC` curve of one entry (gamma, u8Fixed8); `space` is the
/// profile's data colour space (`GRAY`, or anything else to make it unusable for a gray image).
fn icc_gamma_profile(space: &[u8; 4], gamma: f64) -> Vec<u8> {
    let mut p = vec![0u8; 132];
    p[8..12].copy_from_slice(&0x0420_0000u32.to_be_bytes());
    p[12..16].copy_from_slice(b"mntr");
    p[16..20].copy_from_slice(space);
    p[20..24].copy_from_slice(b"XYZ ");
    p[36..40].copy_from_slice(b"acsp");
    p[128..132].copy_from_slice(&1u32.to_be_bytes());
    p.extend_from_slice(b"kTRC");
    p.extend_from_slice(&144u32.to_be_bytes());
    p.extend_from_slice(&14u32.to_be_bytes());
    p.extend_from_slice(b"curv\0\0\0\0");
    p.extend_from_slice(&1u32.to_be_bytes());
    p.extend_from_slice(&((gamma * 256.0).round() as u16).to_be_bytes());
    let n = p.len() as u32;
    p[0..4].copy_from_slice(&n.to_be_bytes());
    p
}

/// Grayscale line art (a black block and a flat gray 128) in an ICC gray space, split with
/// "Converti in DeviceGray": returns the output and the residue's colour space name and the
/// value its gray area got.
fn icc_gray_split(name: &str, profile: Vec<u8>) -> (jbj_lib::job::Summary, String, u8, jbj_lib::pdf::scan::ScanResult) {
    let input = tmp(&format!("{name}.pdf"));
    let output = tmp(&format!("Processed_{name}.pdf"));
    let (w, h) = (120usize, 120usize);
    let mut px = vec![255u8; w * h];
    for y in 10..60 {
        px[y * w + 10..y * w + 110].fill(0);
    }
    for y in 70..110 {
        px[y * w + 10..y * w + 110].fill(128);
    }
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let icc = doc.add_object(Stream::new(dictionary! { "N" => 1 }, profile));
    let im = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "BitsPerComponent" => 8,
            "ColorSpace" => vec![Object::Name(b"ICCBased".to_vec()), icc.into()],
        },
        px,
    ));
    let c = doc.add_object(Stream::new(Dictionary::new(), b"q 72 0 0 72 20 20 cm /Im0 Do Q".to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 200.into(), 200.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let mut s = settings(false);
    s.printers = vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }];
    s.grayscale = true;
    s.device_gray = true;
    s.conformance_check = true;
    let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    let opts = jbj_lib::pdf::scan::ScanOptions { res_x: 1200.0, res_y: 1200.0, enable_resize: true, remove_outside_trim: true, grayscale: true, lighten_solid_blacks: false, rewrite_black: false, device_gray: true, jbig2: false };
    let scanned = jbj_lib::pdf::scan::scan(&jbj_lib::pdf::scan::load(&input).unwrap(), &opts, |_, _| {}).unwrap();

    let out = Document::load(&output).unwrap();
    let pid = *out.get_pages().values().next().unwrap();
    let (res, _) = out.get_page_resources(pid).unwrap();
    let xo = res.unwrap().get(b"XObject").unwrap().as_dict().unwrap();
    for (_, v) in xo.iter() {
        let st = out.dereference(v).unwrap().1.as_stream().unwrap();
        if st.dict.get(b"BitsPerComponent").ok().and_then(|o| o.as_i64().ok()) == Some(8) {
            let cs = st.dict.get(b"ColorSpace").unwrap();
            let cs_name = match out.dereference(cs).unwrap().1 {
                Object::Name(n) => String::from_utf8_lossy(n).into_owned(),
                Object::Array(a) => String::from_utf8_lossy(a[0].as_name().unwrap()).into_owned(),
                other => format!("{other:?}"),
            };
            let data = st.decompressed_content().unwrap_or_else(|_| st.content.clone());
            return (sum, cs_name, data[90 * w + 60], scanned);
        }
    }
    panic!("no gray residue in the output");
}

#[test]
fn e2e_icc_gray_device_gray_follows_the_profile_curve() {
    // linear profile (gamma 1.0): sample 128 is Y 0.50, sRGB-encoded about 188
    let (sum, cs, v, scanned) = icc_gray_split("icc_linear", icc_gamma_profile(b"GRAY", 1.0));
    assert_eq!(cs, "DeviceGray", "{sum:?}");
    assert!((184..=192).contains(&v), "gray 128 through a linear profile must become ~188 in DeviceGray, got {v}");
    assert_eq!(sum.device_gray, 1, "{sum:?}");
    assert_eq!(sum.verified_pages, 1, "the conformance check (hayro, which applies the ICC profile) agrees: {sum:?}");
    assert_eq!(scanned.icc_curve_skipped_dg, 0);
    // gamma 2.2 profile: as DeviceGray already, samples kept
    let (_, cs, v, _) = icc_gray_split("icc_22", icc_gamma_profile(b"GRAY", 2.2));
    assert_eq!((cs.as_str(), v), ("DeviceGray", 128));
}

#[test]
fn e2e_icc_gray_with_unreadable_curve_skips_device_gray() {
    // N = 1 but an RGB profile: its tone curve cannot be used for a gray image
    let (sum, cs, v, scanned) = icc_gray_split("icc_bad", icc_gamma_profile(b"RGB ", 1.0));
    assert_eq!(cs, "ICCBased", "{sum:?}");
    assert_eq!(v, 128, "samples kept");
    assert_eq!(sum.device_gray, 0, "{sum:?}");
    assert_eq!(scanned.icc_curve_skipped_dg, 1);
}

/// A form shared by a readable page and an unreadable one, drawn on the unreadable page after
/// the point where its content stops parsing: the readable page is processed through a copy,
/// the shared form and its image stay exactly as they were for the unreadable page.
#[test]
fn unreadable_page_protects_shared_form_drawn_after_the_error() {
    let input = tmp("unreadable_shared_form.pdf");
    let output = tmp("Processed_unreadable_shared_form.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(checker_600());
    let fm = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form", "BBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
        },
        b"q 36 0 0 36 0 0 cm /Im0 Do Q".to_vec(),
    ));
    let c1 = doc.add_object(Stream::new(Dictionary::new(), b"q 1 0 0 1 50 50 cm /Fm Do Q".to_vec()));
    let c2 = doc.add_object(Stream::new(Dictionary::new(), b"q (never closed Q q 1 0 0 1 50 50 cm /Fm Do Q".to_vec()));
    let mut kids = Vec::new();
    for c in [c1, c2] {
        kids.push(Object::from(doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "Fm" => fm } },
        })));
    }
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let s = Settings { conformance_check: true, ..settings(false) };
    let sum = run(JobInput { input: input.clone(), output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!((sum.unreadable_pages.clone(), sum.resampled, sum.verified_pages), (vec![2], 1, 1), "{sum:?}");

    // what page 2 draws: its content, the form, the form's image
    let reach = |d: &Document, page: u32| -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let pid = *d.get_pages().get(&page).unwrap();
        let p = d.get_dictionary(pid).unwrap();
        let content = d.dereference(p.get(b"Contents").unwrap()).unwrap().1.as_stream().unwrap().content.clone();
        let res = d.dereference(p.get(b"Resources").unwrap()).unwrap().1.as_dict().unwrap();
        let fm = d.dereference(res.get(b"XObject").unwrap().as_dict().unwrap().get(b"Fm").unwrap()).unwrap().1.as_stream().unwrap();
        let fres = d.dereference(fm.dict.get(b"Resources").unwrap()).unwrap().1.as_dict().unwrap();
        let im = d.dereference(fres.get(b"XObject").unwrap().as_dict().unwrap().get(b"Im0").unwrap()).unwrap().1.as_stream().unwrap();
        (content, fm.content.clone(), im.content.clone())
    };
    let (a, b) = (Document::load(&input).unwrap(), Document::load(&output).unwrap());
    assert_eq!(reach(&a, 2), reach(&b, 2), "page 2, its form and the form's image must stay as they were");
    let p1_content = |d: &Document| d.get_page_content(*d.get_pages().get(&1).unwrap());
    let out_p1 = String::from_utf8_lossy(&p1_content(&b)).into_owned();
    assert!(!out_p1.contains("/Fm Do"), "page 1 draws a processed copy of the form, not the shared one: {out_p1}");
}

/// A tiny bitmap stretched over a huge area: its resampled size would need far more memory
/// than the computer has. The job stops with "tooLarge" before allocating, nothing is written.
#[test]
fn image_too_large_for_memory_is_refused_cleanly() {
    let input = tmp("huge_target.pdf");
    let output = tmp("Processed_huge_target.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 16, "Height" => 16, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" },
        vec![0x55u8; 32],
    ));
    // 100000 pt ≈ 1389 inches: 1.67 million px per side at 1200 dpi
    let c = doc.add_object(Stream::new(Dictionary::new(), b"q 100000 0 0 100000 0 0 cm /Im0 Do Q".to_vec()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();
    let s = Settings { printers: vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }], selected_printer: 0, ..Settings::default() };
    match run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}) {
        Err(JobError::Failed(code, detail)) => {
            assert_eq!(code, "tooLarge", "{detail}");
            assert!(detail.starts_with("page 1 image"), "{detail}");
        }
        other => panic!("expected tooLarge, got {other:?}"),
    }
    assert!(!output.exists());
}


/// An encrypted PDF, even one whose user password is empty (lopdf decrypts it on its own and
/// drops /Encrypt), is refused by the analysis and by the job: JBJ never processes them.
#[test]
fn encrypted_pdf_is_refused_even_without_a_user_password() {
    let input = tmp("encrypted.pdf");
    let output = tmp("Processed_encrypted.pdf");
    sample(&input);
    let mut doc = Document::load(&input).unwrap();
    let id = Object::String(b"0123456789abcdef".to_vec(), lopdf::StringFormat::Hexadecimal);
    doc.trailer.set("ID", Object::Array(vec![id.clone(), id]));
    let version = lopdf::EncryptionVersion::V2 { document: &doc, owner_password: "owner", user_password: "", key_length: 128, permissions: lopdf::Permissions::all() };
    let state = lopdf::EncryptionState::try_from(version).unwrap();
    doc.encrypt(&state).unwrap();
    doc.save(&input).unwrap();
    assert!(matches!(load(&input), Err(jbj_lib::pdf::scan::ScanError::Encrypted)));
    let s = settings(false);
    let e = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {});
    assert!(matches!(e, Err(JobError::Failed("encrypted", _))), "{e:?}");
    assert!(!output.exists());
}

/// A colour-only change (K value) on an image drawn by many pages, where it cannot be changed in
/// place (a page left untouched draws it too): one variant, written once and shared by every
/// page, not one copy per page.
#[test]
fn colour_variant_of_a_shared_image_is_written_once() {
    let input = tmp("shared_variant.pdf");
    let output = tmp("Processed_shared_variant.pdf");
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    // 600 px over 36 pt = 1200 dpi: no resampling, only the black level changes
    let row = 75usize;
    let data: Vec<u8> = (0..600).flat_map(|y| (0..row).map(move |x| if (x + y / 8) % 2 == 0 { 0x00 } else { 0xFF })).collect();
    let im = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 600, "Height" => 600, "BitsPerComponent" => 1,
                      "ColorSpace" => vec![Object::Name(b"Indexed".to_vec()), Object::Name(b"DeviceRGB".to_vec()), 1.into(), Object::String(vec![0, 0, 0, 255, 255, 255], lopdf::StringFormat::Hexadecimal)] },
        data,
    ));
    let jbig2 = doc.add_object(Stream::new(
        dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 8, "Height" => 8, "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray", "Filter" => "JBIG2Decode" },
        vec![0u8; 8],
    ));
    let mut kids = Vec::new();
    for p in 0..6 {
        let (content, xo) = if p < 5 {
            ("q 36 0 0 36 50 50 cm /Im0 Do Q".to_string(), dictionary! { "Im0" => im })
        } else {
            ("q 36 0 0 36 50 50 cm /Im0 Do Q q 10 0 0 10 150 150 cm /Jb Do Q".to_string(), dictionary! { "Im0" => im, "Jb" => jbig2 })
        };
        let c = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
        kids.push(Object::Reference(doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => c,
            "MediaBox" => vec![0.into(), 0.into(), 300.into(), 300.into()],
            "Resources" => dictionary! { "XObject" => xo },
        })));
    }
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 6 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(&input).unwrap();

    let s = Settings { printers: vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }], selected_printer: 0, rewrite_black: true, mask_black_level: 0.85, ..Settings::default() };
    let sum = run(JobInput { input, output: output.clone(), settings: &s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap();
    assert_eq!(sum.untouched_pages, vec![6], "{sum:?}");
    assert_eq!(sum.recolored, 5, "{sum:?}");
    let out = Document::load(&output).unwrap();
    let images: Vec<lopdf::ObjectId> = out
        .objects
        .iter()
        .filter(|(_, o)| o.as_stream().is_ok_and(|st| st.dict.get(b"Width").ok().and_then(|w| w.as_i64().ok()) == Some(600)))
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(images.len(), 2, "the original (page 6) and one shared variant: {images:?}");
    // pages 1–5 all draw the same variant object
    let mut drawn = std::collections::HashSet::new();
    for (n, pid) in out.get_pages() {
        if n > 5 {
            continue;
        }
        let (res, _) = out.get_page_resources(pid).unwrap();
        let xo = out.dereference(res.unwrap().get(b"XObject").unwrap()).unwrap().1.as_dict().unwrap();
        for (_, o) in xo.iter() {
            drawn.insert(o.as_reference().unwrap());
        }
    }
    assert_eq!(drawn.len(), 1, "{drawn:?}");
}
