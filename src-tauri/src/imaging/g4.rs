//! CCITT Group 4 (ITU-T T.6) encoder for 1-bit images, with the fewest bits per row.
//!
//! A decoder accepts any sequence of valid modes: pass (when b2 < a1), vertical (when
//! |a1 − b1| ≤ 3) or horizontal (always). The "textbook" choice of T.4 §4.2.1.3 (pass when
//! possible, else vertical, else horizontal) is not the cheapest: prepress encoders switch
//! to horizontal where it costs less, and the `fax` crate's encoder came out about 3 %
//! larger than the files it re-encoded. Here each row picks the cheapest sequence exactly
//! (shortest path over the row's changing elements: a row's choices never affect the
//! others, the next row is coded against pixels, not modes). Decoding stays with the `fax`
//! crate, which makes the round-trip tests independent.
//!
//! Pixels: rows of ⌈width/8⌉ bytes, MSB first, bit 0 = black (CCITT `BlackIs1 false`).

use super::tiff::Bitmap;
use std::sync::OnceLock;

/// T.4 code words: terminating 0–63, make-up 64–1728 (step 64), shared extended 1792–2560.
const WHITE: [&str; 91] = [
    "00110101", "000111", "0111", "1000", "1011", "1100", "1110", "1111", "10011", "10100", "00111", "01000", "001000", "000011", "110100", "110101",
    "101010", "101011", "0100111", "0001100", "0001000", "0010111", "0000011", "0000100", "0101000", "0101011", "0010011", "0100100", "0011000", "00000010", "00000011", "00011010",
    "00011011", "00010010", "00010011", "00010100", "00010101", "00010110", "00010111", "00101000", "00101001", "00101010", "00101011", "00101100", "00101101", "00000100", "00000101", "00001010",
    "00001011", "01010010", "01010011", "01010100", "01010101", "00100100", "00100101", "01011000", "01011001", "01011010", "01011011", "01001010", "01001011", "00110010", "00110011", "00110100",
    // make-up 64…1728
    "11011", "10010", "010111", "0110111", "00110110", "00110111", "01100100", "01100101", "01101000", "01100111", "011001100", "011001101", "011010010", "011010011", "011010100", "011010101",
    "011010110", "011010111", "011011000", "011011001", "011011010", "011011011", "010011000", "010011001", "010011010", "011000", "010011011",
];

const BLACK: [&str; 91] = [
    "0000110111", "010", "11", "10", "011", "0011", "0010", "00011", "000101", "000100", "0000100", "0000101", "0000111", "00000100", "00000111", "000011000",
    "0000010111", "0000011000", "0000001000", "00001100111", "00001101000", "00001101100", "00000110111", "00000101000", "00000010111", "00000011000", "000011001010", "000011001011", "000011001100", "000011001101", "000001101000", "000001101001",
    "000001101010", "000001101011", "000011010010", "000011010011", "000011010100", "000011010101", "000011010110", "000011010111", "000001101100", "000001101101", "000011011010", "000011011011", "000001010100", "000001010101", "000001010110", "000001010111",
    "000001100100", "000001100101", "000001010010", "000001010011", "000000100100", "000000110111", "000000111000", "000000100111", "000000101000", "000001011000", "000001011001", "000000101011", "000000101100", "000001011010", "000001100110", "000001100111",
    // make-up 64…1728
    "0000001111", "000011001000", "000011001001", "000001011011", "000000110011", "000000110100", "000000110101", "0000001101100", "0000001101101", "0000001001010", "0000001001011", "0000001001100", "0000001001101", "0000001110010", "0000001110011", "0000001110100",
    "0000001110101", "0000001110110", "0000001110111", "0000001010010", "0000001010011", "0000001010100", "0000001010101", "0000001011010", "0000001011011", "0000001100100", "0000001100101",
];

/// Extended make-up codes 1792…2560, the same for both colours.
const EXTENDED: [&str; 13] = [
    "00000001000", "00000001100", "00000001101", "000000010010", "000000010011", "000000010100", "000000010101", "000000010110", "000000010111", "000000011100", "000000011101", "000000011110", "000000011111",
];

#[derive(Clone, Copy)]
pub(super) struct Code {
    pub(super) bits: u32,
    pub(super) len: u32,
}

fn code(s: &str) -> Code {
    Code { bits: u32::from_str_radix(s, 2).expect("binary code"), len: s.len() as u32 }
}

pub(super) struct Tables {
    pub(super) white: Vec<Code>,
    pub(super) black: Vec<Code>,
    pub(super) extended: Vec<Code>,
}

pub(super) fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| Tables { white: WHITE.iter().map(|s| code(s)).collect(), black: BLACK.iter().map(|s| code(s)).collect(), extended: EXTENDED.iter().map(|s| code(s)).collect() })
}

const PASS: Code = Code { bits: 0b0001, len: 4 };
const HORIZONTAL: Code = Code { bits: 0b001, len: 3 };
const VERTICAL: [Code; 7] = [
    Code { bits: 0b0000010, len: 7 }, // VL3
    Code { bits: 0b000010, len: 6 },  // VL2
    Code { bits: 0b010, len: 3 },     // VL1
    Code { bits: 0b1, len: 1 },       // V0
    Code { bits: 0b011, len: 3 },     // VR1
    Code { bits: 0b000011, len: 6 },  // VR2
    Code { bits: 0b0000011, len: 7 }, // VR3
];
const EOL: Code = Code { bits: 1, len: 12 };

/// The code words of a run of `n` pixels: 2560-blocks, one make-up code, the terminating code.
fn run_codes(t: &Tables, black: bool, mut n: u32, mut emit: impl FnMut(Code)) {
    let table = if black { &t.black } else { &t.white };
    while n >= 2560 {
        emit(t.extended[12]);
        n -= 2560;
    }
    if n >= 64 {
        let m = n / 64; // 1…39
        emit(if m <= 27 { table[63 + m as usize] } else { t.extended[m as usize - 28] });
        n -= m * 64;
    }
    emit(table[n as usize]);
}

fn run_bits(t: &Tables, black: bool, mut n: u32) -> u32 {
    let table = if black { &t.black } else { &t.white };
    let mut bits = (n / 2560) * t.extended[12].len;
    n %= 2560;
    if n >= 64 {
        let m = n / 64; // 1…39
        bits += if m <= 27 { table[63 + m as usize].len } else { t.extended[m as usize - 28].len };
        n -= m * 64;
    }
    bits + table[n as usize].len
}

struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    fn put(&mut self, c: Code) {
        self.acc = (self.acc << c.len) | u64::from(c.bits);
        self.n += c.len;
        while self.n >= 8 {
            self.n -= 8;
            self.out.push((self.acc >> self.n) as u8);
        }
        self.acc &= (1u64 << self.n) - 1;
    }

    fn run(&mut self, t: &Tables, black: bool, n: u32) {
        run_codes(t, black, n, |c| self.put(c));
    }

    fn finish(mut self) -> Vec<u8> {
        if self.n > 0 {
            self.out.push((self.acc << (8 - self.n)) as u8);
        }
        self.out
    }
}

/// Changing elements of one row: positions where the colour differs from the pixel before
/// (the row starts from an imaginary white pixel). Bit 0 = black.
fn changes(row: &[u8], width: u32, out: &mut Vec<u32>) {
    out.clear();
    let mut white = true;
    for (i, &byte) in row.iter().enumerate() {
        let x0 = i as u32 * 8;
        if x0 >= width {
            break;
        }
        // a whole byte of the current colour has no change
        if byte == if white { 0xFF } else { 0x00 } {
            continue;
        }
        for b in 0..8 {
            let x = x0 + b;
            if x >= width {
                break;
            }
            let pixel_white = (byte >> (7 - b)) & 1 == 1;
            if pixel_white != white {
                out.push(x);
                white = pixel_white;
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Step {
    Pass,
    Vertical(i64),
    /// Runs a0a1 and a1a2, the first in the colour of a0.
    Horizontal(u32, u32, bool),
}

/// Work buffers reused across rows.
#[derive(Default)]
struct RowBuffers {
    cand: Vec<i64>,
    /// Index in `cand` of each coding / reference change.
    coding_at: Vec<usize>,
    reference_at: Vec<usize>,
    cost: Vec<u64>,
    back: Vec<(usize, Step)>,
    steps: Vec<Step>,
}

/// Cheapest mode sequence for one row (`coding`, `reference`: changing elements).
fn encode_row(w: &mut BitWriter, t: &Tables, coding: &[u32], reference: &[u32], width: u32, buf: &mut RowBuffers) {
    // every position a0 can take: start (-1), changes of either line (merged, both sorted),
    // end of the row
    let RowBuffers { cand, coding_at, reference_at, cost, back, .. } = buf;
    cand.clear();
    coding_at.clear();
    reference_at.clear();
    cand.push(-1);
    let (mut i, mut j) = (0, 0);
    while i < coding.len() || j < reference.len() {
        let c = coding.get(i).copied().unwrap_or(u32::MAX);
        let r = reference.get(j).copied().unwrap_or(u32::MAX);
        let next = c.min(r);
        if c == next {
            coding_at.push(cand.len());
            i += 1;
        }
        if r == next {
            reference_at.push(cand.len());
            j += 1;
        }
        cand.push(i64::from(next));
    }
    let end = if *cand.last().expect("start") == i64::from(width) { cand.len() - 1 } else { cand.len() };
    if end == cand.len() {
        cand.push(i64::from(width));
    }
    let n = cand.len();
    // index in `cand` of the k-th change of a line, or of the end of the row
    let at = |list: &[usize], k: usize| list.get(k).copied().unwrap_or(end);
    cost.clear();
    cost.resize(n, u64::MAX);
    back.clear();
    back.resize(n, (0, Step::Pass));
    cost[0] = 0;
    // first coding / reference change right of a0: they only move forward
    let (mut ia, mut jr) = (0usize, 0usize);
    for i in 0..n {
        let a0 = cand[i];
        while ia < coding.len() && i64::from(coding[ia]) <= a0 {
            ia += 1;
        }
        while jr < reference.len() && i64::from(reference[jr]) <= a0 {
            jr += 1;
        }
        if cost[i] == u64::MAX || a0 >= i64::from(width) {
            continue;
        }
        // colour of a0: one flip per coding change at or before it (the row starts white)
        let black = ia % 2 == 1;
        let a1 = coding.get(ia).copied().unwrap_or(width);
        // b1: first reference change right of a0 turning to the opposite colour of a0
        // (changes at even indices turn black: the reference line starts white)
        let mut j = jr;
        if j < reference.len() && (j % 2 == 0) == black {
            j += 1;
        }
        let b1 = reference.get(j).copied().unwrap_or(width);
        let b2 = reference.get(j + 1).copied().unwrap_or(width);
        let base = cost[i];
        let mut relax = |k: usize, bits: u32, step: Step| {
            let c = base + u64::from(bits);
            if c < cost[k] {
                cost[k] = c;
                back[k] = (i, step);
            }
        };
        if b2 < a1 {
            relax(at(reference_at, j + 1), PASS.len, Step::Pass);
        }
        let d = i64::from(a1) - i64::from(b1);
        if d.abs() <= 3 {
            relax(at(coding_at, ia), VERTICAL[(d + 3) as usize].len, Step::Vertical(d));
        }
        let a2 = coding.get(ia + 1).copied().unwrap_or(width);
        let (r1, r2) = (a1 - a0.max(0) as u32, a2 - a1);
        let bits = HORIZONTAL.len + run_bits(t, black, r1) + run_bits(t, !black, r2);
        relax(at(coding_at, ia + 1), bits, Step::Horizontal(r1, r2, black));
    }
    assert!(cost[n - 1] < u64::MAX, "unreachable end of row in G4 encoder");
    let steps = &mut buf.steps;
    steps.clear();
    let mut k = n - 1;
    while k != 0 {
        let (prev, step) = back[k];
        steps.push(step);
        k = prev;
    }
    for &step in steps.iter().rev() {
        match step {
            Step::Pass => w.put(PASS),
            Step::Vertical(d) => w.put(VERTICAL[(d + 3) as usize]),
            Step::Horizontal(r1, r2, black) => {
                w.put(HORIZONTAL);
                w.run(t, black, r1);
                w.run(t, !black, r2);
            }
        }
    }
}

/// Encodes the bitmap as CCITT G4 (K −1), ending with EOFB.
pub fn encode(bm: &Bitmap) -> Vec<u8> {
    encode_within(bm, usize::MAX, None).expect("no limit, no cancel")
}

/// Like [`encode`], giving up (`None`) as soon as the output passes `limit` bytes (another
/// encoding is already smaller: halftones and dithered screens code badly in G4) or when
/// `cancel` is set.
pub fn encode_within(bm: &Bitmap, limit: usize, cancel: Option<&std::sync::atomic::AtomicBool>) -> Option<Vec<u8>> {
    let mut w = BitWriter { out: Vec::with_capacity((bm.data.len() / 10).min(limit.saturating_add(16))), acc: 0, n: 0 };
    if bm.width == 0 || bm.height == 0 {
        w.put(EOL);
        w.put(EOL);
        return Some(w.finish());
    }
    let t = tables();
    let width = bm.width;
    let bpr = Bitmap::bytes_per_row(bm.width);
    let need = bpr.checked_mul(bm.height as usize).expect("bitmap size overflow");
    assert!(bm.data.len() >= need, "bitmap buffer shorter than dimensions: {} < {need}", bm.data.len());
    let mut reference: Vec<u32> = Vec::new(); // imaginary all-white line above the first
    let mut coding: Vec<u32> = Vec::new();
    let mut buf = RowBuffers::default();
    for y in 0..bm.height as usize {
        if y % 64 == 0 && cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
            return None;
        }
        changes(&bm.data[y * bpr..(y + 1) * bpr], width, &mut coding);
        encode_row(&mut w, t, &coding, &reference, width, &mut buf);
        std::mem::swap(&mut reference, &mut coding);
        if w.out.len() > limit {
            return None;
        }
    }
    w.put(EOL);
    w.put(EOL);
    let out = w.finish();
    (out.len() <= limit).then_some(out)
}

/// Decodes `data` with the `fax` crate (independent of this encoder) and checks that it gives
/// back exactly the pixels of `bm` (bit 0 = black, as written): every row, nothing more.
pub fn decodes_to(data: &[u8], bm: &Bitmap) -> bool {
    let (w, h) = (bm.width, bm.height);
    if w == 0 || h == 0 {
        return true;
    }
    let bpr = Bitmap::bytes_per_row(w);
    let mut row = vec![0u8; bpr];
    let mut y = 0usize;
    let mut ok = true;
    let done = fax::decoder::decode_g4(data.iter().copied(), w, Some(h), |transitions| {
        if !ok || y >= h as usize {
            ok = false;
            return;
        }
        // decoded row in the same packing: white = 1, black = 0
        row.fill(0xFF);
        for (x, c) in fax::decoder::pels(transitions, w).enumerate() {
            if c == fax::Color::Black {
                row[x >> 3] &= !(0x80u8 >> (x & 7));
            }
        }
        let src = &bm.data[y * bpr..(y + 1) * bpr];
        // padding bits after the last column are not image data
        let full = (w as usize) / 8;
        if row[..full] != src[..full] {
            ok = false;
        } else if w % 8 != 0 {
            let mask = 0xFFu8 << (8 - w % 8);
            if (row[full] & mask) != (src[full] & mask) {
                ok = false;
            }
        }
        y += 1;
    });
    done.is_some() && ok && y == h as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(data: &[u8], w: u32, h: u32) -> Bitmap {
        let mut bm = Bitmap::blank(w, h, 1);
        let mut y = 0u32;
        fax::decoder::decode_g4(data.iter().copied(), w, Some(h), |transitions| {
            for (x, c) in fax::decoder::pels(transitions, w).enumerate() {
                if c == fax::Color::Black {
                    bm.set_black(x as u32, y, true);
                }
            }
            y += 1;
        });
        assert_eq!(y, h, "rows decoded");
        bm
    }

    fn round_trip(bm: &Bitmap) {
        let enc = encode(bm);
        let back = decode(&enc, bm.width, bm.height);
        assert_eq!(back.data, bm.data, "{}×{}", bm.width, bm.height);
    }

    #[test]
    fn round_trips_edge_cases() {
        // blank, full black, single pixels at the edges, long runs (> 2560), odd widths
        for &(w, h) in &[(1u32, 1u32), (7, 3), (8, 2), (9, 5), (64, 4), (2561, 3), (6000, 4)] {
            round_trip(&Bitmap::blank(w, h, 1));
            let mut full = Bitmap::blank(w, h, 1);
            let mut edges = Bitmap::blank(w, h, 1);
            for y in 0..h {
                for x in 0..w {
                    full.set_black(x, y, true);
                }
                edges.set_black(0, y, y % 2 == 0);
                edges.set_black(w - 1, y, y % 2 == 1);
            }
            round_trip(&full);
            round_trip(&edges);
        }
    }

    #[test]
    fn round_trips_pseudo_random_and_halftone_content() {
        let (w, h) = (1013u32, 257u32);
        let mut bm = Bitmap::blank(w, h, 1);
        let mut s: u32 = 12345;
        for y in 0..h {
            for x in 0..w {
                s = s.wrapping_mul(1103515245).wrapping_add(12345);
                let dot = ((x / 7 + y / 7) % 2 == 0) ^ ((s >> 16) % 23 == 0);
                bm.set_black(x, y, dot);
            }
        }
        round_trip(&bm);
        // thin diagonal lines: vertical mode at every offset, pass mode
        let mut lines = Bitmap::blank(w, h, 1);
        for y in 0..h {
            for k in 0..20u32 {
                let x = (y * (k % 4 + 1) + k * 50) % w;
                lines.set_black(x, y, true);
            }
        }
        round_trip(&lines);
    }

    #[test]
    fn white_rows_cost_one_bit_each() {
        // an all-white image is one V0 per row plus EOFB (24 bits)
        let enc = encode(&Bitmap::blank(100, 80, 1));
        assert_eq!(enc.len(), (80 + 24usize).div_ceil(8));
    }

    #[test]
    fn run_bits_matches_emitted_code_lengths() {
        let t = tables();
        for black in [false, true] {
            for n in 0..=6000u32 {
                let mut exact = 0u32;
                run_codes(t, black, n, |c| exact += c.len);
                assert_eq!(run_bits(t, black, n), exact, "black={black} n={n}");
            }
        }
    }

    #[test]
    fn round_trips_long_horizontal_runs_after_alternating_reference() {
        for &w in &[2559u32, 2560, 2561, 5119, 5120, 5121] {
            // Row 0: alternating pixels -> Row 1: all white -> Row 2: alternating -> Row 3: all black
            let mut bm = Bitmap::blank(w, 4, 1);
            for x in (0..w).step_by(2) {
                bm.set_black(x, 0, true);
                bm.set_black(x, 2, true);
            }
            for x in 0..w {
                bm.set_black(x, 3, true);
            }
            round_trip(&bm);
        }
        let zero = encode(&Bitmap::blank(0, 0, 1));
        assert_eq!(zero, vec![0x00, 0x10, 0x01]);
    }

    /// A slanted line and a block, odd width (padding bits in the last byte).
    fn sample(w: u32, h: u32) -> Bitmap {
        let mut bm = Bitmap::blank(w, h, 1);
        for y in 0..h {
            bm.set_black((y * 3) % w, y, true);
            if y > h / 3 && y < h / 2 {
                for x in w / 4..w / 2 {
                    bm.set_black(x, y, true);
                }
            }
        }
        bm
    }

    #[test]
    fn decodes_to_accepts_own_output_and_ignores_padding_bits() {
        let mut bm = sample(101, 60);
        let enc = encode(&bm);
        assert!(decodes_to(&enc, &bm));
        // garbage in the padding bits of each row is not image data
        let bpr = Bitmap::bytes_per_row(bm.width);
        for y in 0..bm.height as usize {
            bm.data[y * bpr + bpr - 1] ^= 0x07;
        }
        assert!(decodes_to(&enc, &bm));
    }

    #[test]
    fn decodes_to_rejects_wrong_pixels_corrupt_or_short_data() {
        let bm = sample(101, 60);
        let enc = encode(&bm);
        let mut other = bm.clone();
        other.set_black(50, 30, !other.is_black(50, 30));
        assert!(!decodes_to(&enc, &other), "one pixel differs");
        let mut corrupt = enc.clone();
        let mid = corrupt.len() / 2;
        corrupt[mid] ^= 0xA5;
        assert!(!decodes_to(&corrupt, &bm), "corrupt stream");
        assert!(!decodes_to(&enc[..enc.len() / 3], &bm), "truncated stream");
        let taller = sample(101, 61);
        assert!(!decodes_to(&enc, &taller), "fewer rows than the image");
    }

    #[test]
    fn encode_within_stops_over_the_limit_and_on_cancel() {
        let bm = sample(101, 300);
        let full = encode(&bm);
        assert_eq!(encode_within(&bm, full.len(), None), Some(full.clone()));
        assert_eq!(encode_within(&bm, full.len() - 1, None), None);
        let cancel = std::sync::atomic::AtomicBool::new(true);
        assert_eq!(encode_within(&bm, usize::MAX, Some(&cancel)), None);
    }
}
