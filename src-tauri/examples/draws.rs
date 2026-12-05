//! Lists the image draws of one page as the structural audit sees them (debug tool).
//!
//!   cargo run --release --manifest-path src-tauri/Cargo.toml --example draws -- file.pdf PAGE [dpi]
use jbj_lib::pdf::scan::{load, scan, ScanOptions};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let page: u32 = args[1].parse().unwrap();
    let dpi: f64 = args.get(2).and_then(|a| a.parse().ok()).unwrap_or(1200.0);
    let opts = ScanOptions { res_x: dpi, res_y: dpi, enable_resize: true, remove_outside_trim: true, grayscale: false, lighten_solid_blacks: false, rewrite_black: false, device_gray: false, jbig2: false };
    let doc = load(std::path::Path::new(&args[0])).unwrap();
    let r = scan(&doc, &opts, |_, _| {}).unwrap();
    for d in r.draws.iter().filter(|d| d.page == page) {
        let sx = (d.ctm[0] * d.ctm[0] + d.ctm[1] * d.ctm[1]).sqrt();
        let sy = (d.ctm[2] * d.ctm[2] + d.ctm[3] * d.ctm[3]).sqrt();
        println!(
            "/{} {}x{} bits {} stencil {} cs {:?} decode {:?} ctm {:?} res {:.3}x{:.3} pattern {} samples {:x}",
            d.name, d.width, d.height, d.bits, d.stencil, d.cs.as_ref().map(|c| (&c.name, c.indexed.as_ref().map(|i| (&i.0, i.1, i.2, &i.3)))), d.decode, d.ctm,
            d.width as f64 * 72.0 / sx, d.height as f64 * 72.0 / sy, d.in_pattern, d.samples
        );
    }
    for i in r.images.iter().filter(|i| i.page == page) {
        println!("action {}: {:?} resize {}x{} -> {}x{} res {}x{} rot {} unsupported {:?}", i.object_name, i.action, i.pixel_width, i.pixel_height, i.resize_w, i.resize_h, i.res_x, i.res_y, i.rotation, i.unsupported);
    }
}
