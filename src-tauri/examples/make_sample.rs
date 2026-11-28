//! Writes a small test PDF with the typical cases of a print job:
//!
//!   cargo run --manifest-path src-tauri/Cargo.toml --example make_sample -- out.pdf
//!
//! page 1: 1-bit image at 1200 dpi (to resample) · page 2: a form with a 1-bit image at
//! 812.8 dpi (already right for HP Indigo) and a strip in the bleed (outside the trim box) ·
//! page 3: an 8-bit grayscale image and a stencil mask.

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

const W: f64 = 420.0; // A5 in points
const H: f64 = 595.0;
const BLEED: f64 = 9.0;

/// 1-bit halftone dots, 1 = black (DeviceGray with Decode [1 0]).
fn dots(w: usize, h: usize, cell: usize) -> Vec<u8> {
    let row = w.div_ceil(8);
    let mut data = vec![0u8; row * h];
    for y in 0..h {
        for x in 0..w {
            let (cx, cy) = ((x % cell) as f64 - cell as f64 / 2.0, (y % cell) as f64 - cell as f64 / 2.0);
            let r = (cell as f64 / 2.0) * (0.25 + 0.7 * x as f64 / w as f64);
            if cx * cx + cy * cy < r * r {
                data[y * row + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    data
}

fn image(doc: &mut Document, w: usize, h: usize, bits: i64, data: Vec<u8>, extra: Dictionary) -> ObjectId {
    let mut d = dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => w as i64, "Height" => h as i64 };
    if bits > 0 {
        d.set("BitsPerComponent", bits);
        d.set("ColorSpace", "DeviceGray");
    }
    d.extend(&extra);
    let mut s = Stream::new(d, data);
    let _ = s.compress();
    doc.add_object(s)
}

fn page(doc: &mut Document, pages: ObjectId, content: &str, xobjects: Dictionary) -> ObjectId {
    let mut c = Stream::new(Dictionary::new(), content.as_bytes().to_vec());
    let _ = c.compress();
    let content_id = doc.add_object(c);
    doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => content_id,
        "MediaBox" => vec![0.into(), 0.into(), (W + 2.0 * BLEED).into(), (H + 2.0 * BLEED).into()],
        "TrimBox" => vec![BLEED.into(), BLEED.into(), (W + BLEED).into(), (H + BLEED).into()],
        "Resources" => dictionary! { "XObject" => xobjects },
    })
}

fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "jbj-sample.pdf".into());
    let mut doc = Document::with_version("1.6");
    let pages = doc.new_object_id();
    let decode = || dictionary! { "Decode" => vec![1.into(), 0.into()] };

    // page 1: 4×5 inches at 1200 dpi
    let im1 = image(&mut doc, 4800, 6000, 1, dots(4800, 6000, 24), decode());
    let p1 = page(&mut doc, pages, &format!("q 288 0 0 360 {} {} cm /Im1 Do Q", BLEED + 66.0, BLEED + 117.0), dictionary! { "Im1" => im1 });

    // page 2: a form holding an image already at 812.8 dpi (2×2 in → 1626 px), plus a bleed strip
    let im2 = image(&mut doc, 1626, 1626, 1, dots(1626, 1626, 16), decode());
    let mut form = Stream::new(
        dictionary! {
            "Type" => "XObject", "Subtype" => "Form",
            "BBox" => vec![0.into(), 0.into(), 144.into(), 144.into()],
            "Resources" => dictionary! { "XObject" => dictionary! { "ImF" => im2 } },
        },
        b"q 144 0 0 144 0 0 cm /ImF Do Q".to_vec(),
    );
    let _ = form.compress();
    let fm = doc.add_object(form);
    let strip = image(&mut doc, 60, 2000, 1, dots(60, 2000, 12), decode());
    let p2 = page(
        &mut doc,
        pages,
        &format!("q 1 0 0 1 {} {} cm /Fm1 Do Q q {BLEED} 0 0 300 0 150 cm /Strip Do Q", BLEED + 138.0, BLEED + 225.0),
        dictionary! { "Fm1" => fm, "Strip" => strip },
    );

    // page 3: 8-bit gray at 300 dpi and a stencil mask at 600 dpi
    let gray: Vec<u8> = (0..900 * 600).map(|i| ((i % 900) * 255 / 900) as u8).collect();
    let im3 = image(&mut doc, 900, 600, 8, gray, Dictionary::new());
    let mask = image(&mut doc, 1200, 600, 0, dots(1200, 600, 20), dictionary! { "ImageMask" => true });
    let p3 = page(
        &mut doc,
        pages,
        &format!("q 216 0 0 144 {} {} cm /Gray Do Q q 0 0 0 1 k 144 0 0 72 {} {} cm /Mask Do Q", BLEED + 102.0, BLEED + 350.0, BLEED + 138.0, BLEED + 150.0),
        dictionary! { "Gray" => im3, "Mask" => mask },
    );

    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![p1.into(), p2.into(), p3.into()], "Count" => 3 }),
    );
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", catalog);
    doc.compress();
    doc.save(&out).expect("write sample");
    println!("wrote {out}");
}
