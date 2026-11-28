//! Copydot resampler against the reference hashes shipped with the reconstructed Python
//! version (`test_copydot.py`, made independently by the earlier C++ core).

use jbj_lib::imaging::copydot::resample;
use sha2::{Digest, Sha256};

#[test]
fn matches_reference_cpp_vectors() {
    let (w, h) = (80usize, 64usize);
    let stride = w.div_ceil(8);
    let mut ink = vec![0u8; stride * h];
    for y in 0..h {
        for x in 0..w {
            if (x * 3 + y * 17 + (x * y) % 19) % 23 < 9 {
                ink[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    let cases = [
        (1.25, 1.25, "76652a5461325c7bc5762f75f61565909848de79bf0969894fce2cbefa1c6b09"),
        (1.5, 1.5, "2ca83708c744cfcad3c12fce91d1d56ceb711cec2aff9918901403bd0a1f420d"),
        (1.775, 1.775, "3fc2557d66a567db6fc123e6376fa2163d254d8b6e0c5cec323d6074e6ff86dd"),
        (0.8, 0.8, "2621d1dd61e35963afa41429fb1c03353d1f9a0ce69a956bd32d0361629fe9bd"),
        (1.37, 1.37, "3e540a65f28464b0fa93fbd61da4ff8cc755f7424efaccf88a179fb612e8fef8"),
        (1.25, 1.5, "c104966ca6927d839ff7326deef16a7f36471b987c93642ebf0da0d4c5173ef2"),
    ];
    for (sx, sy, digest) in cases {
        let (dw, dh) = ((w as f64 / sx) as usize, (h as f64 / sy) as usize);
        let a = resample(&ink, w, h, sx, sy, dw, dh).unwrap();
        let b = resample(&ink, w, h, sx, sy, dw, dh).unwrap();
        assert_eq!(a, b, "deterministic");
        let got: String = Sha256::digest(&a).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, digest, "sx {sx} sy {sy}");
    }
}
