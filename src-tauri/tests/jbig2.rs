//! JBIG2 images (setting "jbig2"): lossless generic regions decoded exactly, resampled like the
//! same pixels stored plainly, written back without a trace of JBIG2; possibly lossy codings
//! (symbols, halftone, refinement), the setting off, or a stream JBJ cannot vouch for leave the
//! page byte-intact.

use jbj_lib::job::{run, JobInput};
use jbj_lib::log::Log;
use jbj_lib::pdf::extract;
use jbj_lib::settings::{Printer, Settings};
use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/jbig2").join(name)
}

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("jbj-jbig2-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}

/// (width, height, rows of ⌈w/8⌉ bytes with 1 = black)
fn pbm(name: &str) -> (u32, u32, Vec<u8>) {
    let b = std::fs::read(fixture(name)).unwrap();
    let text = String::from_utf8_lossy(&b[..20]).to_string();
    let mut it = text.split_whitespace();
    assert_eq!(it.next(), Some("P4"));
    let (w, h): (u32, u32) = (it.next().unwrap().parse().unwrap(), it.next().unwrap().parse().unwrap());
    let n = (w as usize).div_ceil(8) * h as usize;
    (w, h, b[b.len() - n..].to_vec())
}

fn black(data: &[u8], w: u32, x: u32, y: u32) -> bool {
    data[y as usize * (w as usize).div_ceil(8) + x as usize / 8] & (0x80 >> (x % 8)) != 0
}

/// The JBIG2 image stream of a fixture (its globals added to `doc` when it has some).
fn jbig2_image(doc: &mut Document, name: &str, w: u32, h: u32, extra: Dictionary) -> Stream {
    let mut d = dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64, "Filter" => "JBIG2Decode" };
    if let Ok(g) = std::fs::read(fixture(&format!("{name}.globals"))) {
        let gid = doc.add_object(Stream::new(Dictionary::new(), g));
        d.set("DecodeParms", dictionary! { "JBIG2Globals" => gid });
    }
    for (k, v) in extra {
        d.set(k, v);
    }
    Stream::new(d, std::fs::read(fixture(&format!("{name}.page"))).unwrap())
}

/// One page drawing `image` at 600 dpi (a 1200 dpi printer resamples it).
fn one_page_pdf(path: &Path, build: impl FnOnce(&mut Document) -> Stream) {
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let img = build(&mut doc);
    let (w, h) = (img.dict.get(b"Width").unwrap().as_i64().unwrap(), img.dict.get(b"Height").unwrap().as_i64().unwrap());
    let im = doc.add_object(img);
    let (pw, ph) = (w as f64 * 72.0 / 600.0, h as f64 * 72.0 / 600.0);
    let content = format!("q 0 g {pw} 0 0 {ph} 20 20 cm /Im0 Do Q");
    let c = doc.add_object(Stream::new(Dictionary::new(), content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => c,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
        "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => im } },
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }));
    let cat = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", cat);
    doc.save(path).unwrap();
}

fn settings(jbig2: bool) -> Settings {
    Settings { printers: vec![Printer { name: "1200".into(), x: 1200.0, y: 1200.0 }], selected_printer: 0, jbig2, ..Settings::default() }
}

fn run_job(input: &Path, output: &Path, s: &Settings) -> jbj_lib::job::Summary {
    run(JobInput { input: input.into(), output: output.into(), settings: s, copy_if_unchanged: false }, &AtomicBool::new(false), &Log::none(), &|_| {}).unwrap()
}

/// The image XObject drawn on page 1 of a saved PDF.
fn page_image(path: &Path) -> Stream {
    let doc = Document::load(path).unwrap();
    let page: ObjectId = *doc.get_pages().values().next().unwrap();
    let xo = doc.get_dictionary(page).unwrap().get(b"Resources").unwrap().as_dict().unwrap().get(b"XObject").unwrap().as_dict().unwrap().clone();
    xo.iter()
        .map(|(_, v)| doc.dereference(v).unwrap().1.as_stream().unwrap().clone())
        .find(|s| s.dict.get(b"Subtype").and_then(|o| o.as_name()).ok() == Some(b"Image"))
        .expect("an image on page 1")
}

/// Every generic-region coding of the fixtures (templates 0–3, extended template, custom
/// adaptive pixels, TPGDON, MMR, trailing 0x7FFF markers): the source pixels, exactly.
#[test]
fn decodes_every_generic_region_like_its_source_image() {
    let list = std::fs::read_to_string(fixture("generic.txt")).unwrap();
    let mut n = 0;
    for line in list.lines() {
        let (name, reference) = line.split_once(' ').unwrap();
        let (w, h, want) = pbm(&format!("{reference}.pbm"));
        let mut doc = Document::with_version("1.6");
        let st = jbig2_image(&mut doc, name, w, h, dictionary! { "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" });
        let bm = extract::bitmap(&doc, &st, None, false).unwrap_or_else(|e| panic!("{name}: {e}"));
        // DeviceGray, default /Decode: sample 0 = black (photometric 1 = BlackIsZero)
        assert_eq!((bm.width, bm.height, bm.photometric), (w, h, 1), "{name}");
        for y in 0..h {
            for x in 0..w {
                assert_eq!(bm.is_black(x, y), black(&want, w, x, y), "{name}: pixel {x},{y}");
            }
        }
        n += 1;
    }
    assert_eq!(n, 22);
}

/// Symbol, halftone and refinement codings (where an encoder can substitute shapes: lossy JBIG2)
/// are never decoded: the page stays intact, with the coding as its reason.
#[test]
fn possibly_lossy_codings_leave_the_page_intact() {
    for (name, reference, label) in [
        ("symbol_global", "honeycomb.pbm", extract_label::SYMBOLS),
        ("huffman_text_refine_global_tables", "honeycomb.pbm", extract_label::SYMBOLS),
        ("halftone_global", "maze.pbm", extract_label::HALFTONE),
        ("refine_template0", "truchet.pbm", extract_label::REFINEMENT),
    ] {
        let (w, h, _) = pbm(reference);
        let input = tmp(&format!("{name}.pdf"));
        one_page_pdf(&input, |doc| jbig2_image(doc, name, w, h, dictionary! { "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" }));
        let doc = jbj_lib::pdf::scan::load(&input).unwrap();
        let mut opts = jbj_lib::pdf::scan::ScanOptions::from_settings(&settings(true));
        opts.jbig2 = true;
        let scan = jbj_lib::pdf::scan::scan(&doc, &opts, |_, _| {}).unwrap();
        assert_eq!(scan.untouched_formats, vec![label.to_string()], "{name}");
        let sum = run_job(&input, &tmp(&format!("{name}_out.pdf")), &settings(true));
        assert_eq!(sum.untouched_pages, vec![1], "{name}: {sum:?}");
        assert_eq!(sum.resampled, 0, "{name}");
    }
}

mod extract_label {
    pub use jbj_lib::pdf::jbig2::{LOSSY_HALFTONE as HALFTONE, LOSSY_SYMBOLS as SYMBOLS, REFINEMENT};
}

#[test]
fn setting_off_leaves_the_page_intact() {
    let (w, h, _) = pbm("truchet.pbm");
    let input = tmp("off.pdf");
    one_page_pdf(&input, |doc| jbig2_image(doc, "generic_template0", w, h, dictionary! { "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" }));
    let sum = run_job(&input, &tmp("off_out.pdf"), &settings(false));
    assert_eq!(sum.untouched_pages, vec![1], "{sum:?}");
    assert_eq!(sum.resampled, 0);
}

/// The same pixels stored as JBIG2 or as plain samples give byte-identical output images, for a
/// gray image and for a stencil with an inverted /Decode; nothing of JBIG2 is left on them.
#[test]
fn jbig2_and_plain_samples_give_the_same_output() {
    let (w, h, ink) = pbm("truchet.pbm");
    // the samples the JBIG2 filter outputs, whatever /Decode says: black (JBIG2 1) = 0
    // (ISO 32000-1 §7.4.7), so the plain twin holds the PBM inverted
    let samples: Vec<u8> = ink.iter().map(|b| !b).collect();
    for (label, extra) in [
        ("gray", dictionary! { "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" }),
        // stencil with /Decode [1 0]: sample 1 paints, i.e. the JBIG2 white
        ("stencil", dictionary! { "ImageMask" => true, "Decode" => vec![1.into(), 0.into()] }),
    ] {
        let plain_bits = samples.clone();
        let a_in = tmp(&format!("{label}_jbig2.pdf"));
        let b_in = tmp(&format!("{label}_plain.pdf"));
        let a_out = tmp(&format!("{label}_jbig2_out.pdf"));
        let b_out = tmp(&format!("{label}_plain_out.pdf"));
        let e = extra.clone();
        one_page_pdf(&a_in, |doc| jbig2_image(doc, "generic_template0", w, h, e));
        one_page_pdf(&b_in, |_| {
            let mut d = dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64 };
            for (k, v) in extra {
                d.set(k, v);
            }
            Stream::new(d, plain_bits)
        });
        let s = settings(true);
        let sa = run_job(&a_in, &a_out, &s);
        let sb = run_job(&b_in, &b_out, &s);
        assert_eq!((sa.resampled, sb.resampled), (1, 1), "{label}: {sa:?} {sb:?}");
        assert!(sa.untouched_pages.is_empty(), "{label}: {sa:?}");
        let (ia, ib) = (page_image(&a_out), page_image(&b_out));
        assert_eq!(ia.content, ib.content, "{label}: same pixels, same encoding");
        assert_eq!(ia.dict.get(b"Filter").ok(), ib.dict.get(b"Filter").ok(), "{label}");
        assert_eq!(ia.dict.get(b"DecodeParms").ok(), ib.dict.get(b"DecodeParms").ok(), "{label}: no /JBIG2Globals left");
        assert_eq!(ia.dict.get(b"Decode").ok(), ib.dict.get(b"Decode").ok(), "{label}");
        assert_eq!(ia.dict.get(b"Width").unwrap().as_i64().unwrap(), 2 * w as i64, "{label}: 600 → 1200 dpi");
    }
}

/// A stream whose page size differs from /Width × /Height (or is unreadable) is not decoded:
/// the page stays intact, as for any unsupported format.
#[test]
fn stream_jbj_cannot_vouch_for_leaves_the_page_intact() {
    let (w, h, _) = pbm("truchet.pbm");
    for (label, width, mutate) in [
        ("size", w + 1, None),
        ("truncated", w, Some(|v: &mut Vec<u8>| v.truncate(v.len() - 7))),
    ] {
        let input = tmp(&format!("{label}_bad.pdf"));
        one_page_pdf(&input, |doc| {
            let mut st = jbig2_image(doc, "generic_template0", width, h, dictionary! { "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" });
            if let Some(m) = mutate {
                m(&mut st.content);
            }
            st
        });
        let sum = run_job(&input, &tmp(&format!("{label}_bad_out.pdf")), &settings(true));
        assert_eq!(sum.untouched_pages, vec![1], "{label}: {sum:?}");
    }
}

/// The conformance check renders the original with hayro, whose own JBIG2 decoder (0.4.0)
/// differs from JBJ's: on a stream both decode alike the check passes.
#[test]
fn conformance_check_passes_on_a_jbig2_page() {
    let (w, h, _) = pbm("truchet.pbm");
    let input = tmp("conform.pdf");
    one_page_pdf(&input, |doc| jbig2_image(doc, "generic_template0", w, h, dictionary! { "BitsPerComponent" => 1, "ColorSpace" => "DeviceGray" }));
    let s = Settings { conformance_check: true, ..settings(true) };
    let sum = run_job(&input, &tmp("conform_out.pdf"), &s);
    assert_eq!(sum.resampled, 1, "{sum:?}");
}
