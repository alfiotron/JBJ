//! Copydot Toolkit resampler: area-coverage (box) filter computed straight from the packed 1-bit
//! source, then 1-bit quantisation by error diffusion with deterministic noise and a random
//! left / same column / right transport of the residual (kept across rows).
//!
//! Bit-exact port of the reconstructed `copydot_resample.py` (`_resample_packed`); the
//! reference is kept in `.legato/lab/copydot-src/`. It works on the exact resolution ratio
//! (source dpi / printer dpi), not on the ratio of the rounded pixel sizes, and has its own
//! dithering: the Blue noise / Decorr3, anti-alias and black-lift settings do not apply.
//!
//! The Python version prepares the vertical weights with 40-digit `Decimal`s; here the same
//! sums are done exactly in 2⁻⁸⁰ fixed point (every value is a sum of a few doubles), which
//! gives the same comparisons and truncations.

use rayon::prelude::*;
use std::collections::HashMap;

const NOISE_LEVEL: f64 = 0.25;
const SEED: u32 = 1234;
const TABLE_SIZE: usize = 3000;

/// MS CRT `rand()` sequence used by the original routines.
struct MsRand(u32);

impl MsRand {
    fn new() -> Self {
        MsRand(SEED)
    }
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(214013).wrapping_add(2531011);
        (self.0 >> 16) & 32767
    }
}

#[derive(Debug, Clone, Copy)]
struct Filter {
    k: i64,
    den: i64,
    rational: bool,
    period: i64,
    full: i64,
    half: i64,
}

const RANGE_ERR: &str = "resampling ratio outside the numeric range of the area coverage filter";

fn parameters(sx: f64, sy: f64) -> Result<Filter, &'static str> {
    if !(sx * sy).is_finite() || sx * sy <= 0.0 {
        return Err(RANGE_ERR);
    }
    let kd = (260382391.35 / (sx * sy)).sqrt();
    if !(2.0..=2147483647.0).contains(&kd) {
        return Err(RANGE_ERR);
    }
    let k = kd as i64;
    let den = (1..=40i64)
        .find(|&n| {
            let v = n as f64 * sx;
            (v - (v + 1e-7).floor()).abs() < 1e-7
        })
        .unwrap_or(0);
    let rational = den != 0;
    let den = if rational { den } else { 40 };
    let period = ((den as f64 * sx + 0.5) as i64).max(1);
    let kf = k as f64;
    let area = kf * kf * sy * sx;
    let full = if rational {
        ((1.0 - 2.0 / kf) * area + 0.5) as i64
    } else if den as f64 * sx < 0.5 {
        (area * 0.5) as i64
    } else {
        ((1.0 - 1.0 / (den as f64 * sx)) * (1.0 - 1.0 / kf) * area + 0.5) as i64
    };
    let half = ((area + 1.0) * 0.5) as i64;
    Ok(Filter { k, den, rational, period, full, half })
}

/// Per-byte, per-phase lookup table of horizontal coverages.
struct Horizontal {
    /// [phase][byte value][j]
    lut: Vec<i32>,
    max_count: usize,
    counts: Vec<usize>,
    phase_ids: Vec<usize>,
    positions: Vec<usize>,
    core_width: usize,
}

impl Horizontal {
    fn new(byte_count: usize, core_width: usize, sx: f64, f: &Filter) -> Result<Self, &'static str> {
        let (den, period, rational) = (f.den, f.period, f.rational);
        let dn = den as f64;
        let mut geometries: Vec<(Vec<f64>, bool)> = Vec::new();
        let mut ids: HashMap<i64, usize> = HashMap::new();
        let mut phase_ids = Vec::with_capacity(byte_count);
        let mut tails: Vec<bool> = Vec::with_capacity(byte_count);
        let mut state = 0u8;
        for b in 0..byte_count {
            let mut q: i64;
            if rational {
                q = (b as i64 * den * 8).rem_euclid(period);
            } else {
                q = (((b * 8) as f64 % sx) * dn + 0.5) as i64;
                if q == period {
                    q = 0;
                }
                let rem = sx - q as f64 / dn;
                if b > 0 {
                    if state == 1 && rem >= sx - 1.0 / dn {
                        *tails.last_mut().unwrap() = true;
                    } else if state >= 2 && rem < 1.0 / dn {
                        q = 0;
                    }
                }
            }
            if !(0..period).contains(&q) {
                return Err("area coverage filter phase not representable for this ratio");
            }
            let phase_id = *ids.entry(q).or_insert_with(|| {
                let mut t = sx - q as f64 / dn;
                let mut ends = Vec::new();
                while t <= 7.999999 {
                    ends.push(t);
                    t += sx;
                }
                ends.push(8.0);
                geometries.push((ends, t < 8.000001));
                geometries.len() - 1
            });
            phase_ids.push(phase_id);
            let tail = geometries[phase_id].1;
            tails.push(tail);
            if !rational {
                if tail {
                    state = 2;
                } else {
                    let remain = sx - ((q as f64 / dn + 8.0) % sx);
                    state = if remain < 1.0 / dn { 1 } else { 0 };
                    if remain >= sx - 1.0 / dn {
                        state = 3;
                    }
                }
            }
        }
        let counts: Vec<usize> = geometries.iter().map(|(e, _)| e.len()).collect();
        let max_count = counts.iter().copied().max().unwrap_or(1);
        let kf = f.k as f64;
        let mut lut = vec![0i32; geometries.len() * 256 * max_count];
        for (pid, (ends, _)) in geometries.iter().enumerate() {
            let mut left = 0.0f64;
            for (j, &right) in ends.iter().enumerate() {
                let mut bw = [0i32; 8];
                for (bit, w) in bw.iter_mut().enumerate() {
                    let (hi, lo) = ((bit as f64 + 1.0).min(right), (bit as f64).max(left));
                    *w = if hi > lo { ((hi - lo) * kf + 0.5) as i32 } else { 0 };
                }
                for value in 0..256usize {
                    let mut s = 0i32;
                    for (bit, w) in bw.iter().enumerate() {
                        if value & (128 >> bit) != 0 {
                            s = s.wrapping_add(*w);
                        }
                    }
                    lut[(pid * 256 + value) * max_count + j] = s;
                }
                left = right;
            }
        }
        let mut positions = Vec::with_capacity(byte_count);
        let mut pos = 0usize;
        for (&pid, &tail) in phase_ids.iter().zip(&tails) {
            positions.push(pos);
            pos += counts[pid] - if tail { 0 } else { 1 };
        }
        Ok(Horizontal { lut, max_count, counts, phase_ids, positions, core_width })
    }

    /// Coverage of one source row (packed, 1 = ink) on the output columns.
    fn row(&self, packed: &[u8], out: &mut [i32]) {
        out.fill(0);
        for (b, &v) in packed.iter().enumerate() {
            let pid = self.phase_ids[b];
            let base = self.positions[b];
            if base >= self.core_width {
                continue;
            }
            let entry = &self.lut[(pid * 256 + v as usize) * self.max_count..];
            let n = self.counts[pid].min(self.core_width - base);
            for j in 0..n {
                out[base + j] = out[base + j].wrapping_add(entry[j]);
            }
        }
    }
}

const FIX_BITS: u32 = 80;
const FIX_ONE: i128 = 1 << FIX_BITS;

/// A double as an exact 2⁻⁸⁰ fixed-point value (exact for the ratios JBJ uses).
fn fix(x: f64) -> i128 {
    let v = x * (FIX_ONE as f64);
    debug_assert!(v.fract() == 0.0, "{x} is not a multiple of 2^-80");
    v as i128
}

/// For each output row: the (source row, vertical weight) pairs.
fn vertical(sh: usize, dh: usize, sy: f64, k: i64) -> Vec<Vec<(usize, i32)>> {
    let mut rows: Vec<Vec<(usize, i32)>> = vec![Vec::new(); dh];
    let dsy = fix(sy);
    let mut outrow = 0usize;
    for srcy in 0..sh {
        let mut m = srcy as f64 % sy;
        if sy - m < 1e-5 {
            m = 0.0;
        }
        let mut mody = fix(m);
        let mut remaining = FIX_ONE;
        let (mut completed, mut j) = (0usize, 0usize);
        while remaining > 0 {
            let last = mody + remaining;
            let part;
            // last < sy + 0.00001  ⇔  (last − sy) · 100000 < 1
            if (last - dsy) * 100_000 < FIX_ONE {
                part = remaining;
                if (last - dsy) * 100_000 > -FIX_ONE {
                    completed += 1;
                }
                remaining = 0;
            } else {
                let rest = last - dsy;
                part = remaining - rest;
                remaining = rest;
                mody = 0;
                completed += 1;
            }
            // int(k · part + 0.5), truncated toward zero like Python's int(Decimal)
            let wy = (k as i128 * part + FIX_ONE / 2) / FIX_ONE;
            if wy != 0 && outrow + j < dh {
                rows[outrow + j].push((srcy, wy as i32));
            }
            j += 1;
        }
        outrow += completed;
    }
    rows
}

#[inline]
fn wrap32(v: i64) -> i64 {
    v as i32 as i64
}

struct Quantizer {
    full: i64,
    half: i64,
    unit: i64,
    noise: Vec<i64>,
    shifts: Vec<i64>,
    random: MsRand,
    errors: Vec<i64>,
}

impl Quantizer {
    fn new(width: usize, full: i64, half: i64) -> Self {
        let unit = half * 2;
        let mut r = MsRand::new();
        let noise = (0..TABLE_SIZE).map(|_| ((0.5 - r.next() as f64 / 32767.0) * unit as f64 * NOISE_LEVEL + 0.5) as i64).collect();
        let shifts = (0..TABLE_SIZE).map(|_| -1 - (r.next() as f64 / 32768.0 * -3.0) as i64).collect();
        let mut random = MsRand::new();
        for _ in 0..TABLE_SIZE {
            random.next();
        }
        Quantizer { full, half, unit, noise, shifts, random, errors: vec![0; width + 3] }
    }

    /// One output row (1 = white, packed).
    fn row(&mut self, coverage: &[i32], dest: &mut [u8]) {
        dest.fill(0xFF);
        let mut i = ((self.random.next() * 2991) as f64 / 32767.0) as usize;
        let e = &mut self.errors;
        for (x, &c) in coverage.iter().enumerate() {
            let c = c as i64;
            let mut black = false;
            let ex = x + 1;
            if c != 0 {
                if c >= self.full {
                    black = true;
                } else {
                    let mut value = wrap32(e[ex] + c + self.noise[i]);
                    if value > self.half {
                        value -= self.unit;
                        black = true;
                    }
                    e[ex] = value;
                }
            }
            let shift = self.shifts[i];
            if shift != 0 {
                let to = (ex as i64 + shift) as usize;
                e[to] = wrap32(e[to] + e[ex]);
                e[ex] = 0;
            }
            if black {
                dest[x >> 3] &= !(128u8 >> (x & 7));
            }
            i += 1;
            // the table wraps only at the end of a byte, as in the original
            if x & 7 == 7 && i > 2991 {
                i = 0;
            }
        }
    }
}

/// True when the ratios `sx`, `sy` are inside the numeric range of the filter ([`resample`]
/// refuses the others and the default engine takes over).
pub fn supports(sx: f64, sy: f64) -> bool {
    parameters(sx, sy).is_ok() && fix(sy) > 0
}

/// Resamples a packed 1-bit image (`ink`: 1 = black, rows of ⌈sw/8⌉ bytes, padding bits 0)
/// with source/output ratios `sx`, `sy` to `dw × dh`. Returns packed rows of ⌈dw/8⌉ bytes
/// with 1 = white (padding bits white).
pub fn resample(ink: &[u8], sw: usize, sh: usize, sx: f64, sy: f64, dw: usize, dh: usize) -> Result<Vec<u8>, &'static str> {
    if dw == 0 || dh == 0 {
        return Err("the output would be smaller than one pixel");
    }
    let src_stride = sw.div_ceil(8);
    if ink.len() < src_stride * sh {
        return Err("source buffer too small");
    }
    let f = parameters(sx, sy)?;
    if fix(sy) <= 0 {
        return Err(RANGE_ERR);
    }
    let stride = dw.div_ceil(8);
    let core_width = stride * 8;
    let horizontal = Horizontal::new(src_stride, core_width, sx, &f)?;
    let vert = vertical(sh, dh, sy, f.k);
    let mut quantizer = Quantizer::new(core_width, f.full, f.half);
    let mut output = vec![0u8; stride * dh];

    // Coverage rows are independent: computed in parallel by blocks, then quantised in order.
    const BLOCK: usize = 128;
    let mut coverage = vec![0i32; core_width * BLOCK];
    for y0 in (0..dh).step_by(BLOCK) {
        let y1 = (y0 + BLOCK).min(dh);
        let lo = vert[y0..y1].iter().flat_map(|r| r.iter().map(|&(s, _)| s)).min();
        let hi = vert[y0..y1].iter().flat_map(|r| r.iter().map(|&(s, _)| s)).max();
        let hrows: Vec<i32> = match (lo, hi) {
            (Some(lo), Some(hi)) => {
                let mut h = vec![0i32; core_width * (hi - lo + 1)];
                h.par_chunks_mut(core_width).enumerate().for_each(|(i, out)| {
                    let sy_ = lo + i;
                    horizontal.row(&ink[sy_ * src_stride..(sy_ + 1) * src_stride], out);
                });
                h
            }
            _ => Vec::new(),
        };
        let lo = lo.unwrap_or(0);
        coverage[..core_width * (y1 - y0)].par_chunks_mut(core_width).enumerate().for_each(|(i, cov)| {
            cov.fill(0);
            for &(srcy, w) in &vert[y0 + i] {
                let h = &hrows[(srcy - lo) * core_width..(srcy - lo + 1) * core_width];
                for (c, &v) in cov.iter_mut().zip(h) {
                    *c = c.wrapping_add(v.wrapping_mul(w));
                }
            }
        });
        for y in y0..y1 {
            let cov = &coverage[(y - y0) * core_width..(y - y0 + 1) * core_width];
            quantizer.row(cov, &mut output[y * stride..(y + 1) * stride]);
        }
    }
    if dw % 8 != 0 {
        let pad = (1u8 << (8 - dw % 8)) - 1;
        for row in output.chunks_mut(stride) {
            row[stride - 1] |= pad;
        }
    }
    Ok(output)
}

/// Output columns the source actually reaches (at least half a column of coverage) when a
/// `sw`-pixel row is resampled with ratio `sx` to `dw` columns. With a ratio that is not a
/// fraction n/d (d ≤ 40) the horizontal phases are quantised to 1/40 source pixel and the
/// source can end a few columns before `dw` (6166 → 6286 px: 3 columns): [`resample`] leaves
/// them white, as the original toolkit does.
pub fn covered_columns(sw: usize, sx: f64, sy: f64, dw: usize) -> Result<usize, &'static str> {
    let f = parameters(sx, sy)?;
    let src_stride = sw.div_ceil(8);
    let core_width = dw.div_ceil(8) * 8;
    let horizontal = Horizontal::new(src_stride, core_width, sx, &f)?;
    let mut row = vec![0xFFu8; src_stride];
    if sw % 8 != 0 {
        row[src_stride - 1] = 0xFFu8 << (8 - sw % 8);
    }
    let mut cov = vec![0i32; core_width];
    horizontal.row(&row, &mut cov);
    let cov = &cov[..dw.min(core_width)];
    let full = cov.iter().copied().max().unwrap_or(0);
    Ok(cov.iter().rposition(|&c| c > 0 && 2 * c >= full).map_or(0, |i| i + 1))
}

/// [`resample`], then the columns on the right that the source does not reach (see
/// [`covered_columns`]) repeat the last column reached, so an image keeps its ink up to its
/// right edge instead of ending in a white strip. [`resample`] itself stays bit-exact.
pub fn resample_edge_filled(ink: &[u8], sw: usize, sh: usize, sx: f64, sy: f64, dw: usize, dh: usize) -> Result<Vec<u8>, &'static str> {
    let mut out = resample(ink, sw, sh, sx, sy, dw, dh)?;
    let covered = covered_columns(sw, sx, sy, dw)?;
    if covered == 0 || covered >= dw {
        return Ok(out);
    }
    let stride = dw.div_ceil(8);
    let last = covered - 1;
    for row in out.chunks_mut(stride) {
        let white = row[last >> 3] & (128u8 >> (last & 7)) != 0;
        for x in covered..dw {
            let bit = 128u8 >> (x & 7);
            if white {
                row[x >> 3] |= bit;
            } else {
                row[x >> 3] &= !bit;
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_filled_reaches_the_right_edge() {
        // a solid black row: Copydot alone ends 3 columns short at this ratio
        for (sw, dw) in [(6166usize, 6286usize), (2000, 2039), (1000, 1020), (6166, 6000)] {
            let (sh, dh) = (12, 12);
            let ink = pattern(sw, sh, |_, _| true);
            let sx = sw as f64 / dw as f64;
            let plain = resample(&ink, sw, sh, sx, 1.0, dw, dh).unwrap();
            let filled = resample_edge_filled(&ink, sw, sh, sx, 1.0, dw, dh).unwrap();
            let stride = dw.div_ceil(8);
            let white = |o: &[u8], x: usize, y: usize| o[y * stride + x / 8] & (0x80 >> (x % 8)) != 0;
            let tail = (0..dw).rev().take_while(|&x| white(&plain, x, 6)).count();
            if (sw, dw) == (6166, 6286) {
                assert_eq!(tail, 3, "the toolkit's own white tail");
            }
            for y in 0..dh {
                assert!((0..dw).all(|x| !white(&filled, x, y)), "{sw}→{dw}: white left at row {y}");
                // only the tail changes
                assert_eq!(filled[y * stride..y * stride + (dw - tail) / 8], plain[y * stride..y * stride + (dw - tail) / 8]);
            }
        }
    }

    fn pattern(w: usize, h: usize, black: impl Fn(usize, usize) -> bool) -> Vec<u8> {
        let stride = w.div_ceil(8);
        let mut d = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                if black(x, y) {
                    d[y * stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        d
    }

    #[test]
    fn identity_keeps_every_pixel() {
        let (w, h) = (37, 29);
        let ink = pattern(w, h, |x, y| (x * 3 + y * 17 + (x * y) % 19) % 23 < 9);
        let out = resample(&ink, w, h, 1.0, 1.0, w, h).unwrap();
        let stride = w.div_ceil(8);
        for y in 0..h {
            for x in 0..w {
                let ink_bit = ink[y * stride + x / 8] & (0x80 >> (x % 8)) != 0;
                let white = out[y * stride + x / 8] & (0x80 >> (x % 8)) != 0;
                assert_eq!(ink_bit, !white, "({x},{y})");
            }
        }
    }

    #[test]
    fn uniform_images_stay_uniform() {
        for ink_value in [false, true] {
            let ink = pattern(37, 29, |_, _| ink_value);
            for (w, h) in [(23, 17), (61, 47), (11, 53), (7, 5), (1, 1)] {
                let out = resample(&ink, 37, 29, 37.0 / w as f64, 29.0 / h as f64, w, h).unwrap();
                let stride = w.div_ceil(8);
                for y in 0..h {
                    for x in 0..w {
                        let white = out[y * stride + x / 8] & (0x80 >> (x % 8)) != 0;
                        assert_eq!(white, !ink_value, "ink {ink_value} {w}x{h} at ({x},{y})");
                    }
                }
            }
        }
    }

    #[test]
    fn rejects_out_of_range_ratios() {
        assert!(resample(&[0], 1, 1, 0.0, 1.0, 1, 1).is_err());
        assert!(resample(&[0], 1, 1, f64::NAN, 1.0, 1, 1).is_err());
        assert!(resample(&[0], 1, 1, 1.0, 1.0, 0, 1).is_err());
    }
}
