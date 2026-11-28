//! Compare the Rust resampler with the original Java `MangaResize`.
//!
//!   golden input <out.tif> <width> <height> [pm]     manga-like 1-bit test page (screentone, lines, solids)
//!   golden run <in.tif> <out.tif> <dstW> <dstH> <ALGO> <DITHER> <rotation> <aa> <aaMax> <adaptive> <blackLift>
//!   golden mask <in.tif> <out.tif> dpiX dpiY coverage edgeKeep minArea threshold   solid-black lightening
//!   golden compare <a.tif> <b.tif>                    pixels that differ
//!
//! ALGO: LANCZOS BICUBIC MITCHELL BSPLINE · DITHER: BLUE_NOISE DECORR3 (same names as Java).

use jbj_lib::imaging::bluenoise::BlueNoiseMask;
use jbj_lib::imaging::resize::{resize, Algorithm, DitherMode, Params};
use jbj_lib::imaging::tiff::{read_file, write_file, Bitmap};
use std::path::Path;

fn test_page(w: u32, h: u32, pm: u8) -> Bitmap {
    let mut b = Bitmap::blank(w, h, pm);
    let (fw, fh) = (w as f64, h as f64);
    for y in 0..h {
        for x in 0..w {
            let (xf, yf) = (x as f64, y as f64);
            // screentone: 45° dot screen, ~20 px cell (60 lpi at 1200 dpi), density grows to the right
            let cell = 20.0;
            let (u, v) = ((xf + yf) / std::f64::consts::SQRT_2, (xf - yf) / std::f64::consts::SQRT_2);
            let (cu, cv) = (u.rem_euclid(cell) - cell / 2.0, v.rem_euclid(cell) - cell / 2.0);
            let density = 0.1 + 0.8 * xf / fw;
            let r = cell * (density / std::f64::consts::PI).sqrt();
            let mut black = yf > fh * 0.25 && yf < fh * 0.75 && cu * cu + cv * cv < r * r;
            // solid black panel and white gutter
            if yf < fh * 0.2 && xf < fw * 0.45 {
                black = true;
            }
            if (yf - fh * 0.22).abs() < 6.0 {
                black = false;
            }
            // ink lines (panel borders and diagonal strokes)
            if (xf - fw * 0.5).abs() < 3.0 || (yf - fh * 0.8).abs() < 2.0 {
                black = true;
            }
            if yf > fh * 0.82 && ((xf * 0.6 - yf).rem_euclid(37.0)) < 2.5 {
                black = true;
            }
            if black {
                b.set_black(x, y, true);
            }
        }
    }
    b
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.first().map(String::as_str) {
        Some("input") => {
            let pm = a.get(4).map(|v| v.parse().unwrap()).unwrap_or(0);
            let page = test_page(a[2].parse().unwrap(), a[3].parse().unwrap(), pm);
            write_file(&page, Path::new(&a[1])).unwrap();
        }
        Some("run") => {
            let src = read_file(Path::new(&a[1])).unwrap();
            let algorithm = match a[5].as_str() {
                "LANCZOS" => Algorithm::Lanczos,
                "BICUBIC" => Algorithm::Bicubic,
                "BSPLINE" => Algorithm::BSpline,
                _ => Algorithm::Mitchell,
            };
            let dither_mode = if a[6] == "DECORR3" { DitherMode::Decorr3 } else { DitherMode::BlueNoise };
            let p = Params {
                algorithm,
                dither_mode,
                rotation_degrees: a[7].parse().unwrap(),
                anti_alias: a[8].parse().unwrap(),
                anti_alias_max: a[9].parse().unwrap(),
                adaptive_downscale: a[10].parse().unwrap(),
                black_lift: a[11].parse().unwrap(),
                ..Params::default()
            };
            let t0 = std::time::Instant::now();
            let out = resize(&src, a[3].parse().unwrap(), a[4].parse().unwrap(), &p);
            write_file(&out.bitmap, Path::new(&a[2])).unwrap();
            eprintln!("rust {:.3}s", t0.elapsed().as_secs_f64());
        }
        Some("mask") => {
            // golden mask <in.tif> <out.tif> dpiX dpiY coverage edgeKeep minArea threshold
            let mut bm = read_file(Path::new(&a[1])).unwrap();
            let m = BlueNoiseMask::new(a[3].parse().unwrap(), a[4].parse().unwrap(), a[5].parse().unwrap(), a[6].parse().unwrap(), a[7].parse().unwrap(), a[8].parse().unwrap());
            let st = m.apply(&mut bm);
            eprintln!("holes {} of {}", st.holes, st.interior);
            write_file(&bm, Path::new(&a[2])).unwrap();
        }
        Some("compare") => {
            let x = read_file(Path::new(&a[1])).unwrap();
            let y = read_file(Path::new(&a[2])).unwrap();
            if (x.width, x.height) != (y.width, y.height) {
                println!("SIZE DIFFERS {}x{} vs {}x{}", x.width, x.height, y.width, y.height);
                std::process::exit(1);
            }
            let mut diff = 0u64;
            for yy in 0..x.height {
                for xx in 0..x.width {
                    diff += (x.is_black(xx, yy) != y.is_black(xx, yy)) as u64;
                }
            }
            let total = x.width as u64 * x.height as u64;
            println!(
                "{}x{} pm {}/{}  differing pixels {diff} ({:.4}%)  black {} vs {}",
                x.width,
                x.height,
                x.photometric,
                y.photometric,
                diff as f64 * 100.0 / total as f64,
                x.count_black(),
                y.count_black()
            );
        }
        _ => eprintln!("usage: golden input|run|compare …"),
    }
}
