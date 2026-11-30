//! The Rust resampler must give exactly the same bitmap as the original Java `MangaResize`.
//! Reference outputs (`tests/fixtures/resize/java_*.tif`) were produced by the Java code itself
//! (see `scripts/golden-java.sh`); this test needs no Java to run. Since JBJ is independent from
//! the Java, a reference changed on purpose is regenerated from JBJ itself (noted in `cases.txt`).

use jbj_lib::imaging::resize::{resize, Algorithm, DitherMode, Params};
use jbj_lib::imaging::tiff::read_file;
use std::path::PathBuf;

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/resize")
}

#[test]
fn matches_java_pixel_for_pixel() {
    let cases = std::fs::read_to_string(fixtures().join("cases.txt")).unwrap();
    let mut checked = 0;
    for line in cases.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [name, input, w, h, algo, dither, rot, aa, aa_max, adaptive, lift] = f[..] else { panic!("bad line {line}") };
        let src = read_file(&fixtures().join(format!("{input}.tif"))).unwrap();
        let expected = read_file(&fixtures().join(format!("java_{name}.tif"))).unwrap();
        let p = Params {
            algorithm: match algo {
                "LANCZOS" => Algorithm::Lanczos,
                "BICUBIC" => Algorithm::Bicubic,
                "BSPLINE" => Algorithm::BSpline,
                _ => Algorithm::Mitchell,
            },
            dither_mode: if dither == "DECORR3" { DitherMode::Decorr3 } else { DitherMode::BlueNoise },
            rotation_degrees: rot.parse().unwrap(),
            anti_alias: aa.parse().unwrap(),
            anti_alias_max: aa_max.parse().unwrap(),
            adaptive_downscale: adaptive.parse().unwrap(),
            black_lift: lift.parse().unwrap(),
            ..Params::default()
        };
        let got = resize(&src, w.parse().unwrap(), h.parse().unwrap(), &p).bitmap;
        assert_eq!((got.width, got.height, got.photometric), (expected.width, expected.height, expected.photometric), "{name}: size");
        let mut diff = 0;
        for y in 0..got.height {
            for x in 0..got.width {
                diff += (got.is_black(x, y) != expected.is_black(x, y)) as u32;
            }
        }
        assert_eq!(diff, 0, "{name}: {diff} pixels differ from Java");
        checked += 1;
    }
    assert!(checked >= 13, "only {checked} cases checked");
}
