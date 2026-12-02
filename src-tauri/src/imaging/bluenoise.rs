//! Solid-black lightening with a blue-noise hole pattern — port of the Java `BlueNoiseMask`
//! (1-bit fast path). Large solid black areas (connected regions of at least
//! `min_solid_area` pixels, shrunk by `edge_keep` pixels so contours stay untouched) get
//! white holes where the void-and-cluster tile is below `1 − coverage`.

use super::random::JavaRandom;
use super::tiff::Bitmap;
use rayon::prelude::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use crate::LockExt;
use std::sync::{Arc, Mutex, OnceLock};

const TILE_BASE: usize = 128;
const SIGMA: f32 = 1.9;
/// `(int) Math.ceil(SIGMA * 4)`
const FILTER_RADIUS: i64 = 8;

pub struct BlueNoiseMask {
    tile: Arc<Vec<f32>>,
    tile_w: usize,
    tile_h: usize,
    pub coverage: f64,
    edge_keep: u32,
    min_area: u32,
    solid_threshold: u32,
}

/// Statistics of one application (for the log).
#[derive(Debug, Default, Clone, Copy)]
pub struct Applied {
    pub interior: u64,
    pub holes: u64,
}

/// Java `roundToPowerOfTwo` (nearest power of two, at least 16).
fn round_pow2(n: usize) -> usize {
    let mut p = 1usize;
    while p < n {
        p <<= 1;
    }
    if (p as i64 - n as i64) < (n as i64 - (p / 2) as i64) { p } else { 16.max(p / 2) }
}

impl BlueNoiseMask {
    /// Java `BlueNoiseMask.create` (the tile is stretched along the higher resolution).
    /// `coverage` must be in (0, 1).
    pub fn new(dpi_x: f64, dpi_y: f64, coverage: f64, edge_keep: u32, min_area: u32, solid_threshold: u32) -> Self {
        let base = dpi_x.min(dpi_y);
        let tw = round_pow2(16.max((TILE_BASE as f64 * dpi_x / base).round() as usize));
        let th = round_pow2(16.max((TILE_BASE as f64 * dpi_y / base).round() as usize));
        Self { tile: tile(tw, th), tile_w: tw, tile_h: th, coverage, edge_keep, min_area, solid_threshold }
    }

    /// Punches the holes into a 1-bit bitmap in place (Java `applyTo1BitRaw`).
    pub fn apply(&self, bm: &mut Bitmap) -> Applied {
        self.apply_cancellable(bm, &AtomicBool::new(false)).expect("uncancelled")
    }

    /// Like [`BlueNoiseMask::apply`], returning `None` early when `cancel` is set.
    pub fn apply_cancellable(&self, bm: &mut Bitmap, cancel: &AtomicBool) -> Option<Applied> {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (w, h) = (bm.width as usize, bm.height as usize);
        let bpr = Bitmap::bytes_per_row(bm.width);
        let black_bit = if bm.photometric == 0 { 1 } else { 0 };
        let black_qualifies = self.solid_threshold < 256; // gray 0 ≤ threshold
        let white_qualifies = self.solid_threshold >= 255;
        let data = &bm.data;
        let mut solid = vec![false; w * h];
        solid.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            let raw = &data[y * bpr..(y + 1) * bpr];
            for (x, s) in row.iter_mut().enumerate() {
                let bit = (raw[x >> 3] >> (7 - (x & 7))) & 1;
                *s = if bit == black_bit { black_qualifies } else { white_qualifies };
            }
        });
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let large = keep_large_connected(&solid, w, h, self.min_area as usize, cancel)?;
        drop(solid);
        let mask = erode(&large, w, h, self.edge_keep as usize, cancel)?;
        drop(large);
        if cancel.load(Ordering::Relaxed) {
            return None;
        }

        let threshold = (1.0 - self.coverage) as f32;
        let (mx, my) = (self.tile_w - 1, self.tile_h - 1);
        let white_is_set = bm.photometric != 0;
        let tile = &self.tile;
        let tw = self.tile_w;
        let counts: Vec<(u64, u64)> = bm
            .data
            .par_chunks_mut(bpr)
            .enumerate()
            .map(|(y, raw)| {
                let trow = (y & my) * tw;
                let mrow = &mask[y * w..(y + 1) * w];
                let (mut ic, mut hc) = (0u64, 0u64);
                for (x, &m) in mrow.iter().enumerate() {
                    if !m {
                        continue;
                    }
                    ic += 1;
                    if tile[trow + (x & mx)] < threshold {
                        let bit = 0x80u8 >> (x & 7);
                        if white_is_set { raw[x >> 3] |= bit } else { raw[x >> 3] &= !bit }
                        hc += 1;
                    }
                }
                (ic, hc)
            })
            .collect();
        let (interior, holes) = counts.iter().fold((0, 0), |a, c| (a.0 + c.0, a.1 + c.1));
        Some(Applied { interior, holes })
    }
}

/// Tiles are expensive to make (void-and-cluster): one per size, kept for the session.
fn tile(w: usize, h: usize) -> Arc<Vec<f32>> {
    type TileCache = OnceLock<Mutex<HashMap<(usize, usize), Arc<Vec<f32>>>>>;
    static CACHE: TileCache = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(t) = cache.locked().get(&(w, h)) {
        return t.clone();
    }
    let t = Arc::new(generate_void_and_cluster(w, h, 42));
    cache.locked().insert((w, h), t.clone());
    t
}

fn add_energy(en: &mut [f32], tw: usize, th: usize, pos: usize, inv_s2: f32, sign: f32) {
    let (px, py) = ((pos % tw) as i64, (pos / tw) as i64);
    let (w, h) = (tw as i64, th as i64);
    for dy in -FILTER_RADIUS..=FILTER_RADIUS {
        let ny = ((py + dy) % h + h) % h;
        let dy2 = (dy * dy) as f32;
        let row = (ny * w) as usize;
        for dx in -FILTER_RADIUS..=FILTER_RADIUS {
            let nx = (((px + dx) % w + w) % w) as usize;
            let d2 = (dx * dx) as f32 + dy2;
            en[row + nx] += sign * ((d2 * inv_s2) as f64).exp() as f32;
        }
    }
}

/// Java `generateVoidAndCluster` (values rank / (n − 1)).
fn generate_void_and_cluster(tw: usize, th: usize, seed: i64) -> Vec<f32> {
    let n = tw * th;
    let mut rng = JavaRandom::new(seed);
    let inv_s2 = -0.5f32 / (SIGMA * SIGMA);
    let mut bin = vec![false; n];
    let mut placed = 0;
    while placed < n / 10 {
        let p = rng.next_int(n as i32) as usize;
        if !bin[p] {
            bin[p] = true;
            placed += 1;
        }
    }
    let mut en = vec![0f32; n];
    for (i, &on) in bin.iter().enumerate() {
        if on {
            add_energy(&mut en, tw, th, i, inv_s2, 1.0);
        }
    }
    let tightest = |bin: &[bool], en: &[f32]| {
        let (mut best, mut e) = (usize::MAX, f32::NEG_INFINITY);
        for i in 0..n {
            if bin[i] && en[i] > e {
                e = en[i];
                best = i;
            }
        }
        best
    };
    let largest_void = |bin: &[bool], en: &[f32]| {
        let (mut best, mut e) = (usize::MAX, f32::INFINITY);
        for i in 0..n {
            if !bin[i] && en[i] < e {
                e = en[i];
                best = i;
            }
        }
        best
    };
    for _ in 0..n {
        let c = tightest(&bin, &en);
        bin[c] = false;
        add_energy(&mut en, tw, th, c, inv_s2, -1.0);
        let v = largest_void(&bin, &en);
        if v == c {
            bin[c] = true;
            add_energy(&mut en, tw, th, c, inv_s2, 1.0);
            break;
        }
        bin[v] = true;
        add_energy(&mut en, tw, th, v, inv_s2, 1.0);
    }
    let conv = bin.clone();
    let conv_e = en.clone();
    let count = conv.iter().filter(|&&b| b).count();
    let mut rank = vec![-1i64; n];
    for r in (0..count).rev() {
        let b = tightest(&bin, &en);
        bin[b] = false;
        rank[b] = r as i64;
        add_energy(&mut en, tw, th, b, inv_s2, -1.0);
    }
    bin.copy_from_slice(&conv);
    en.copy_from_slice(&conv_e);
    for r in count..n {
        let b = largest_void(&bin, &en);
        bin[b] = true;
        rank[b] = r as i64;
        add_energy(&mut en, tw, th, b, inv_s2, 1.0);
    }
    let denom = 1.max(n - 1) as f32;
    rank.iter().map(|&r| r as f32 / denom).collect()
}

/// Keeps the 4-connected components with at least `min_area` pixels (Java `keepLargeConnected`).
fn keep_large_connected(input: &[bool], w: usize, h: usize, min_area: usize, cancel: &AtomicBool) -> Option<Vec<bool>> {
    let mut out = vec![false; input.len()];
    let mut stack: Vec<usize> = Vec::with_capacity(1024.max(w));
    let mut small: Vec<usize> = Vec::with_capacity(min_area.max(1));
    for start in 0..input.len() {
        if start & 0x3FFF == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        if !input[start] || out[start] {
            continue;
        }
        stack.clear();
        stack.push(start);
        small.clear();
        let mut size = 0usize;
        let mut large = false;
        while let Some(p) = stack.pop() {
            let (y, x) = (p / w, p % w);
            let idx = y * w + x;
            if !input[idx] || out[idx] {
                continue;
            }
            let mut xl = x;
            while xl > 0 && input[y * w + xl - 1] && !out[y * w + xl - 1] {
                xl -= 1;
            }
            let mut xr = x;
            while xr + 1 < w && input[y * w + xr + 1] && !out[y * w + xr + 1] {
                xr += 1;
            }
            for xx in xl..=xr {
                let i = y * w + xx;
                if out[i] {
                    continue;
                }
                out[i] = true;
                size += 1;
                if !large {
                    if small.len() < min_area {
                        small.push(i);
                    }
                    if size >= min_area {
                        large = true;
                    }
                }
            }
            for ny in [y.wrapping_sub(1), y + 1] {
                if ny >= h {
                    continue;
                }
                let row = ny * w;
                let mut x = xl;
                while x <= xr {
                    while x <= xr && (!input[row + x] || out[row + x]) {
                        x += 1;
                    }
                    if x > xr {
                        break;
                    }
                    stack.push(row + x);
                    x += 1;
                    while x <= xr && input[row + x] && !out[row + x] {
                        x += 1;
                    }
                }
            }
        }
        if !large {
            for &i in &small {
                out[i] = false;
            }
        }
    }
    Some(out)
}

/// 8-connected erosion by `r` passes via a Chebyshev distance transform (Java `erode`).
fn erode(input: &[bool], w: usize, h: usize, r: usize, cancel: &AtomicBool) -> Option<Vec<bool>> {
    if r == 0 {
        return Some(input.to_vec());
    }
    let inf = (r + 1).min(u16::MAX as usize) as u16;
    let mut d: Vec<u16> = input.iter().map(|&b| if b { inf } else { 0 }).collect();
    for y in 0..h {
        if y & 0xFF == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        for x in 0..w {
            let i = y * w + x;
            if d[i] == 0 {
                continue;
            }
            let mut best = if x > 0 { d[i - 1] } else { 0 };
            if y > 0 {
                let n = i - w;
                best = best.min(if x > 0 { d[n - 1] } else { 0 }).min(d[n]).min(if x + 1 < w { d[n + 1] } else { 0 });
            } else {
                best = 0;
            }
            d[i] = d[i].min(best.saturating_add(1).min(inf));
        }
    }
    for y in (0..h).rev() {
        if y & 0xFF == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        for x in (0..w).rev() {
            let i = y * w + x;
            if d[i] == 0 {
                continue;
            }
            let mut best = if x + 1 < w { d[i + 1] } else { 0 };
            if y + 1 < h {
                let s = i + w;
                best = best.min(if x + 1 < w { d[s + 1] } else { 0 }).min(d[s]).min(if x > 0 { d[s - 1] } else { 0 });
            } else {
                best = 0;
            }
            d[i] = d[i].min(best.saturating_add(1).min(inf));
        }
    }
    let r = r.min(u16::MAX as usize - 1) as u16;
    Some(d.iter().map(|&v| v > r).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pow2_like_java() {
        assert_eq!(round_pow2(128), 128);
        assert_eq!(round_pow2(192), 128); // tie: p−n = n−p/2 = 64, not <, so the smaller one (as Java)
        assert_eq!(round_pow2(200), 256);
    }

    #[test]
    fn small_regions_and_edges_untouched() {
        // 200×100: a 120×80 solid block (large) and a 6×6 dot (small)
        let mut bm = Bitmap::blank(200, 100, 1);
        for y in 10..90 {
            for x in 10..130 {
                bm.set_black(x, y, true);
            }
        }
        for y in 40..46 {
            for x in 160..166 {
                bm.set_black(x, y, true);
            }
        }
        let before = bm.clone();
        let m = BlueNoiseMask::new(1200.0, 1200.0, 0.85, 3, 1200, 20);
        let st = m.apply(&mut bm);
        assert!(st.holes > 0);
        let cov = 1.0 - st.holes as f64 / st.interior as f64;
        assert!((cov - 0.85).abs() < 0.03, "coverage {cov}");
        // the small dot and a 3-px border of the block are unchanged
        for y in 40..46 {
            for x in 160..166 {
                assert!(bm.is_black(x, y));
            }
        }
        for x in 10..130 {
            assert_eq!(bm.is_black(x, 10), before.is_black(x, 10));
            assert_eq!(bm.is_black(x, 12), before.is_black(x, 12));
        }
        // nothing becomes black
        for y in 0..100 {
            for x in 0..200 {
                assert!(!bm.is_black(x, y) || before.is_black(x, y));
            }
        }
    }
}
