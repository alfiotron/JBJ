//! Counts stencil draws by fill (black / white / other) and the pages with a white stencil (debug tool).
//!
//!   cargo run --release --manifest-path src-tauri/Cargo.toml --example stencil_fills -- file.pdf
use jbj_lib::pdf::color::Space;
use jbj_lib::pdf::scan::{load, scan, ScanOptions};

fn main() {
    let path = std::env::args().nth(1).unwrap();
    let opts = ScanOptions { res_x: 1200.0, res_y: 1200.0, enable_resize: false, remove_outside_trim: false, grayscale: false, lighten_solid_blacks: false, rewrite_black: false, device_gray: false, jbig2: false };
    let r = scan(&load(std::path::Path::new(&path)).unwrap(), &opts, |_, _| {}).unwrap();
    let (mut black, mut white, mut other) = (0, 0, 0);
    let mut white_pages = Vec::new();
    for d in r.draws.iter().filter(|d| d.stencil) {
        let f = &d.fill;
        let is_white = f.op.is_some()
            && match (f.space, f.values.len()) {
                (Space::DeviceGray | Space::Gray, 1) => f.values[0] >= 0.99,
                (Space::DeviceCMYK | Space::Cmyk, 4) => f.values.iter().all(|v| *v <= 0.01),
                (Space::DeviceRGB | Space::Rgb, 3) => f.values.iter().all(|v| *v >= 0.99),
                _ => false,
            };
        if f.is_black() {
            black += 1;
        } else if is_white {
            white += 1;
            if white_pages.last() != Some(&d.page) {
                white_pages.push(d.page);
            }
        } else {
            other += 1;
        }
    }
    let shown: Vec<String> = white_pages.iter().take(12).map(|p| p.to_string()).collect();
    println!("{:45} stencils: black {black:4}  white {white:4}  other {other:4}  | pages with white stencils: {} [{}{}]",
        std::path::Path::new(&path).file_stem().unwrap().to_string_lossy(), white_pages.len(), shown.join(","), if white_pages.len() > 12 { ",…" } else { "" });
}
