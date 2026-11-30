//! Statistics of the 8-bit grayscale images of a PDF, for "Grigi che sono tratto" (debug tool):
//! colour space, how much near-black ink, how populated the tones just above it are (where the
//! split at 4/5 would cut), and what the line-art test decides.
//!
//!   cargo run --release --manifest-path src-tauri/Cargo.toml --example gray_stats -- file.pdf
use jbj_lib::pdf::{colorspace, extract};
use lopdf::{Document, Object};

fn main() {
    let path = std::env::args().nth(1).expect("file.pdf");
    let doc = Document::load(&path).expect("load");
    let name = std::path::Path::new(&path).file_stem().unwrap().to_string_lossy().to_string();
    let (mut n, mut accepted) = (0, 0);
    for (id, obj) in &doc.objects {
        let Object::Stream(st) = obj else { continue };
        let d = &st.dict;
        if d.get(b"Subtype").ok().and_then(|o| o.as_name().ok()) != Some(b"Image") {
            continue;
        }
        if d.get(b"BitsPerComponent").ok().and_then(|o| o.as_i64().ok()) != Some(8) {
            continue;
        }
        let Some(cs) = d.get(b"ColorSpace").ok().and_then(|o| colorspace::read(&doc, o, None, 0)) else { continue };
        if cs.components != 1 || cs.indexed.is_some() {
            continue;
        }
        let Ok((w, h, px)) = extract::gray8(&doc, st) else { continue };
        n += 1;
        let mut hist = [0usize; 256];
        for &v in &px {
            hist[v as usize] += 1;
        }
        let black: usize = hist[0..=4].iter().sum();
        let band: usize = hist[5..=24].iter().sum();
        // tones just above the cut, per bin, against the near-black ink, per bin
        let ratio = if black > 0 { (band as f64 / 20.0) / (black as f64 / 5.0) } else { 0.0 };
        let line_art = extract::is_grayscale_line_art_pixels(&px, w as usize);
        let contour = extract::shading_contour(&px, w as usize);
        accepted += usize::from(line_art);
        println!(
            "{name} {id:?} {}×{} {}: black {:.2} %, band 5–24 {:.2} %, band/black per bin {ratio:.3}, shading contour {contour} px, line art {line_art}",
            w,
            h,
            cs.name,
            black as f64 * 100.0 / px.len() as f64,
            band as f64 * 100.0 / px.len() as f64,
        );
    }
    println!("{name}: {n} grayscale images, {accepted} taken as line art");
}
