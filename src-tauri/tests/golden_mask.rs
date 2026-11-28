//! Solid-black lightening must give exactly the same bitmap as the original Java
//! `BlueNoiseMask` (reference files made by the Java code, see scripts/golden-java.sh).

use jbj_lib::imaging::bluenoise::BlueNoiseMask;
use jbj_lib::imaging::tiff::read_file;
use std::path::PathBuf;

#[test]
fn matches_java_pixel_for_pixel() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/resize");
    let cases = std::fs::read_to_string(dir.join("mask_cases.txt")).unwrap();
    let mut n = 0;
    for line in cases.lines().filter(|l| !l.trim().is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split_whitespace().collect();
        let [name, input, dx, dy, cov, edge, area, thr] = f[..] else { panic!("bad line {line}") };
        let mut bm = read_file(&dir.join(format!("{input}.tif"))).unwrap();
        let expected = read_file(&dir.join(format!("javamask_{name}.tif"))).unwrap();
        let m = BlueNoiseMask::new(dx.parse().unwrap(), dy.parse().unwrap(), cov.parse().unwrap(), edge.parse().unwrap(), area.parse().unwrap(), thr.parse().unwrap());
        let st = m.apply(&mut bm);
        assert!(st.holes > 0, "{name}: no holes");
        assert_eq!((bm.width, bm.height, bm.photometric), (expected.width, expected.height, expected.photometric), "{name}");
        let mut diff = 0;
        for y in 0..bm.height {
            for x in 0..bm.width {
                diff += (bm.is_black(x, y) != expected.is_black(x, y)) as u32;
            }
        }
        assert_eq!(diff, 0, "{name}: {diff} pixels differ from Java");
        n += 1;
    }
    assert_eq!(n, 4);
}
