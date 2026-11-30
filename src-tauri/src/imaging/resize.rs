//! Resampling engine for 1-bit manga pages — port of the Java `MangaResize`.
//!
//! Pipeline (all on a 16-bit buffer, 65535 = paper, 0 = ink):
//!   1. separable resize from the packed 1-bit source (Lanczos-3 / Bicubic / Mitchell / B-Spline)
//!   2. optional bicubic rotation
//!   3. post-processing: risk grid → selective blur, black lift, anti-moiré warp (Decorr3 only)
//!   4. dithering back to 1 bit: Blue noise or Decorr3 (serpentine error diffusion)
//!
//! `Algorithm::Copydot` (Copydot Toolkit) works the other way round: it needs a bitmap and
//! gives a bitmap, with no final dithering. A rotated draw is rotated (bicubic) and dithered
//! at the source resolution first, then resampled by Copydot (see `copydot.rs`).
//!
//! Float operations are done in `f32` in the same order as the Java code and the random
//! draws use bit-exact copies of Java's generators, so results match the Java tool
//! (tiny differences can only come from `exp`/`sin` rounding in the last bit).

use super::random::{JavaRandom, SplittableRandom};
use super::tiff::Bitmap;
use rayon::prelude::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Lanczos,
    Bicubic,
    Mitchell,
    BSpline,
    /// Copydot Toolkit: area coverage + its own error diffusion, 1 bit → 1 bit (`copydot.rs`).
    Copydot,
}

impl Algorithm {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "lanczos" => Algorithm::Lanczos,
            "bicubic" => Algorithm::Bicubic,
            "bspline" => Algorithm::BSpline,
            "copydot" => Algorithm::Copydot,
            _ => Algorithm::Mitchell,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DitherMode {
    Decorr3,
    BlueNoise,
}

impl DitherMode {
    pub fn from_setting(s: &str) -> Self {
        if s == "decorr3" { DitherMode::Decorr3 } else { DitherMode::BlueNoise }
    }
}

/// Java `MangaResize.Params` (defaults as there; JBJ's ImageElaborator passes aa 1.0 / 1.1).
#[derive(Clone, Debug)]
pub struct Params {
    pub rotation_degrees: f64,
    pub algorithm: Algorithm,
    pub threshold_jitter: f32,
    pub jitter_seed: i64,
    pub anti_alias: f32,
    pub anti_alias_max: f32,
    pub adaptive_downscale: bool,
    pub black_lift: f32,
    pub dither_mode: DitherMode,
    /// Also return the blur / pattern risk maps as 8-bit images (debug).
    pub risk_maps: bool,
    /// Exact source/output ratio (source dpi / printer dpi) for Copydot; None = from the sizes.
    pub scale: Option<(f64, f64)>,
    /// Source image DPI `(res_x, res_y)` along the source bitmap's own X/Y axes (if known).
    pub source_dpi: Option<(f64, f64)>,
    /// Target printer DPI `(pr_x, pr_y)` along the page's horizontal/vertical axes (if known).
    pub printer_dpi: Option<(f64, f64)>,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            rotation_degrees: 0.0,
            algorithm: Algorithm::BSpline,
            threshold_jitter: 0.04,
            jitter_seed: 42,
            anti_alias: 1.0,
            anti_alias_max: 1.5,
            adaptive_downscale: true,
            black_lift: 0.0,
            dither_mode: DitherMode::Decorr3,
            risk_maps: false,
            scale: None,
            source_dpi: None,
            printer_dpi: None,
        }
    }
}

/// An 8-bit grayscale image (risk map, white = no risk).
pub struct GrayImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Default)]
pub struct RiskMaps {
    pub blur: Option<GrayImage>,
    pub pattern: Option<GrayImage>,
}

pub struct ResizeOutput {
    pub bitmap: Bitmap,
    pub risk: RiskMaps,
    pub copydot_fallback: bool,
}

// ── 16-bit ↔ float ──────────────────────────────────────────────────────
const S_SCALE: f32 = 65535.0;
const S_INV: f32 = 1.0 / 65535.0;
const S_HALF: u32 = 32768;
const BLUE_NOISE_TILE_SIZE: usize = 64;

#[inline]
fn s2f(s: u16) -> f32 {
    s as f32 * S_INV
}

#[allow(clippy::manual_clamp)]
#[inline]
fn f2s(f: f32) -> u16 {
    if f.is_nan() {
        return 0;
    }
    (f.min(1.0).max(0.0) * S_SCALE + 0.5) as i32 as u16
}

#[inline]
fn sq(x: f32) -> f32 {
    x * x
}

#[allow(clippy::manual_clamp)]
#[inline]
fn clamp01(v: f32) -> f32 {
    v.min(1.0).max(0.0)
}

/// `(float) Math.exp(x)` with a float argument.
#[inline]
fn expf(x: f32) -> f32 {
    (x as f64).exp() as f32
}

/// Java `Math.round(float)`.
#[inline]
fn java_round(x: f32) -> i32 {
    (x + 0.5).floor() as i32
}

fn rng_float(rng: &mut SplittableRandom) -> f32 {
    (rng.next_double() * 2.0 - 1.0) as f32
}

// ── Public API ──────────────────────────────────────────────────────────

/// Resizes (and rotates) a 1-bit bitmap to `dst_w × dst_h`, returning a 1-bit bitmap with the
/// same PhotometricInterpretation (Java `MangaResize.resize`).
pub fn resize(src: &Bitmap, dst_w: u32, dst_h: u32, p: &Params) -> ResizeOutput {
    resize_cancellable(src, dst_w, dst_h, p, &AtomicBool::new(false)).expect("uncancelled")
}

/// Like [`resize`], aborting between internal passes and returning `None` if `cancel` is set.
pub fn resize_cancellable(src: &Bitmap, dst_w: u32, dst_h: u32, p: &Params, cancel: &AtomicBool) -> Option<ResizeOutput> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (sw, sh) = (src.width as usize, src.height as usize);
    let (dw, dh) = (dst_w.max(1) as usize, dst_h.max(1) as usize);
    let photometric = if src.photometric == 0 { 0 } else { 1 };

    if p.algorithm == Algorithm::Copydot {
        if let Some(out) = resize_copydot(src, dw, dh, p, cancel) {
            return Some(out);
        }
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        // ratio outside the numeric range of the filter: the default engine does it
        let mut out = resize_cancellable(src, dst_w, dst_h, &Params { algorithm: Algorithm::Mitchell, ..p.clone() }, cancel)?;
        out.copydot_fallback = true;
        return Some(out);
    }

    let ratio = (sw as f32 / dw as f32).max(sh as f32 / dh as f32);

    // ── auto-adjustment (quadratic curve) ──
    let mut effective_aa = p.anti_alias.max(1.0);
    let mut effective_aa_max = p.anti_alias_max.max(effective_aa);
    let mut dither_block = 8usize;
    let mut black_lift = p.black_lift;
    if p.adaptive_downscale && ratio > 2.0 {
        let t = 1.0f32.min((ratio - 2.0) / 2.0);
        let intensity = t * t;
        let boost = intensity * 0.3;
        effective_aa += boost;
        effective_aa_max += boost;
        black_lift += intensity * 0.12;
        dither_block = if intensity > 0.3 { 4 } else { 8 };
    }

    // 1. resize
    let mut img = resize_from_raw(&src.data, sw, sh, dw, dh, p.algorithm, effective_aa, photometric);
    let (mut w, mut h) = (dw, dh);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    // 2. rotation
    if p.rotation_degrees.abs() > 0.001 {
        let (r, rw, rh) = rotate_bicubic(&img, w, h, p.rotation_degrees);
        img = r;
        w = rw;
        h = rh;
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if (p.rotation_degrees.abs() - 90.0).abs() > 0.05 {
            if let Some((px, py)) = p.printer_dpi {
                if px.is_finite() && py.is_finite() && px > 0.0 && py > 0.0 && (px - py).abs() > 1e-6 {
                    let iso = px.max(py);
                    let nw = ((w as f64 * px / iso).round() as usize).max(1);
                    let nh = ((h as f64 * py / iso).round() as usize).max(1);
                    img = resize_u16(&img, (w, h), (nw, nh), p.algorithm, 1.0);
                    w = nw;
                    h = nh;
                    if cancel.load(Ordering::Relaxed) {
                        return None;
                    }
                }
            }
        }
    }

    // 3. post-processing
    let perturb = p.dither_mode == DitherMode::Decorr3;
    let risk = post_process(&mut img, w, h, effective_aa, effective_aa_max, black_lift, p.jitter_seed, perturb, p.risk_maps);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    // 4. binarization
    let bm = match p.dither_mode {
        DitherMode::Decorr3 => dither_decorr3(&img, w, h, p.threshold_jitter, p.jitter_seed, dither_block),
        DitherMode::BlueNoise => dither_blue_noise(&img, w, h, p.jitter_seed),
    };
    Some(ResizeOutput { bitmap: Bitmap::from_bools(&bm, w as u32, h as u32, photometric), risk, copydot_fallback: false })
}

fn unpack_u16(src: &Bitmap) -> Vec<u16> {
    let (w, h) = (src.width, src.height);
    let mut gray = Vec::with_capacity(w as usize * h as usize);
    for y in 0..h {
        for x in 0..w {
            gray.push(if src.is_black(x, y) { 0 } else { u16::MAX });
        }
    }
    gray
}

/// Copydot Toolkit. Rotation first (bicubic on a 16-bit copy at the source resolution, then
/// the chosen dithering back to 1 bit), then the Copydot resampling, which needs no dithering.
fn resize_copydot(src: &Bitmap, dw: usize, dh: usize, p: &Params, cancel: &AtomicBool) -> Option<ResizeOutput> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let (sw0, sh0) = (src.width as usize, src.height as usize);
    let (sx, sy) = match p.scale {
        Some((x, y)) if x.is_finite() && y.is_finite() && x > 0.0 && y > 0.0 => (x, y),
        _ => (sw0 as f64 / dw as f64, sh0 as f64 / dh as f64),
    };
    if p.rotation_degrees.abs() > 0.001 {
        let photometric = if src.photometric == 0 { 0 } else { 1 };
        let (sx_rot, sy_rot, gray, gw, gh) = match (p.source_dpi, p.printer_dpi) {
            (Some((src_x, src_y)), Some((pr_x, pr_y)))
                if src_x.is_finite()
                    && src_y.is_finite()
                    && pr_x.is_finite()
                    && pr_y.is_finite()
                    && src_x > 0.0
                    && src_y > 0.0
                    && pr_x > 0.0
                    && pr_y > 0.0 =>
            {
                let src_iso = src_x.max(src_y);
                let (gray, gw, gh) = if (src_x - src_y).abs() > 0.05 {
                    let gw = ((sw0 as f64 * src_iso / src_x).round() as usize).max(1);
                    let gh = ((sh0 as f64 * src_iso / src_y).round() as usize).max(1);
                    (resize_from_raw(&src.data, sw0, sh0, gw, gh, Algorithm::Bicubic, 1.0, photometric), gw, gh)
                } else {
                    (unpack_u16(src), sw0, sh0)
                };
                // The rotated canvas is aligned with page axes at isotropic resolution `src_iso`.
                (src_iso / pr_x, src_iso / pr_y, gray, gw, gh)
            }
            _ => (sx, sy, unpack_u16(src), sw0, sh0),
        };
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let (r, rw, rh) = rotate_bicubic(&gray, gw, gh, p.rotation_degrees);
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let bm = match p.dither_mode {
            DitherMode::Decorr3 => dither_decorr3(&r, rw, rh, p.threshold_jitter, p.jitter_seed, 8),
            DitherMode::BlueNoise => dither_blue_noise(&r, rw, rh, p.jitter_seed),
        };
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let rotated = Bitmap::from_bools(&bm, rw as u32, rh as u32, src.photometric);
        let (ow, oh) = (((rw as f64 / sx_rot).round() as usize).max(1), ((rh as f64 / sy_rot).round() as usize).max(1));
        let q = Params { rotation_degrees: 0.0, scale: Some((sx_rot, sy_rot)), source_dpi: None, printer_dpi: None, ..p.clone() };
        return resize_copydot(&rotated, ow, oh, &q, cancel);
    }
    let (sw, sh) = (sw0, sh0);
    let stride = sw.div_ceil(8);
    let pad = if sw % 8 == 0 { 0xFF } else { 0xFFu8 << (8 - sw % 8) };
    // ink = 1: WhiteIsZero data as it is, BlackIsZero inverted; padding bits cleared
    let mut ink: Vec<u8> = if src.photometric == 0 { src.data.clone() } else { src.data.iter().map(|b| !b).collect() };
    for row in ink.chunks_mut(stride) {
        row[stride - 1] &= pad;
    }
    let white = super::copydot::resample_edge_filled(&ink, sw, sh, sx, sy, dw, dh).ok()?;
    let photometric = if src.photometric == 0 { 0 } else { 1 };
    // output 1 = white: BlackIsZero as it is, WhiteIsZero inverted
    let ostride = dw.div_ceil(8);
    let opad = if dw % 8 == 0 { 0xFF } else { 0xFFu8 << (8 - dw % 8) };
    let mut data: Vec<u8> = if photometric == 1 { white } else { white.iter().map(|b| !b).collect() };
    for row in data.chunks_mut(ostride) {
        row[ostride - 1] &= opad;
    }
    Some(ResizeOutput { bitmap: Bitmap { width: dw as u32, height: dh as u32, photometric, data }, risk: RiskMaps::default(), copydot_fallback: false })
}

// ── Resize ──────────────────────────────────────────────────────────────

fn mitchell_w(t: f32, b: f32, c: f32) -> f32 {
    let t = t.abs();
    if t < 1.0 {
        (1.0 / 6.0) * ((12.0 - 9.0 * b - 6.0 * c) * t * t * t + (-18.0 + 12.0 * b + 6.0 * c) * t * t + (6.0 - 2.0 * b))
    } else if t < 2.0 {
        (1.0 / 6.0)
            * ((-b - 6.0 * c) * t * t * t + (6.0 * b + 30.0 * c) * t * t + (-12.0 * b - 48.0 * c) * t + (8.0 * b + 24.0 * c))
    } else {
        0.0
    }
}

fn lanczos_w(x: f32, a: i32) -> f32 {
    if x == 0.0 {
        return 1.0;
    }
    if x.abs() >= a as f32 {
        return 0.0;
    }
    let px = std::f64::consts::PI * x as f64;
    (px.sin() * (px / a as f64).sin() / (px * px / a as f64)) as f32
}

fn weight(algo: Algorithm, x: f32) -> f32 {
    match algo {
        Algorithm::Lanczos => lanczos_w(x, 3),
        Algorithm::Bicubic => mitchell_w(x, 0.0, 0.5),
        Algorithm::Mitchell => mitchell_w(x, 1.0 / 3.0, 1.0 / 3.0),
        Algorithm::BSpline | Algorithm::Copydot => mitchell_w(x, 1.0, 0.0),
    }
}

struct TapTable {
    span: usize,
    idx: Vec<usize>,
    w: Vec<f32>,
    wsum: Vec<f32>,
}

fn build_taps(src: usize, dst: usize, algo: Algorithm, ratio: f32, fs: f32, sup: i64) -> TapTable {
    let span = (2 * sup) as usize;
    let mut t = TapTable { span, idx: vec![0; dst * span], w: vec![0.0; dst * span], wsum: vec![0.0; dst] };
    for d in 0..dst {
        let c = (d as f32 + 0.5) / ratio - 0.5;
        let s0 = (c as f64).floor() as i64 - sup + 1;
        let mut ws = 0.0f32;
        for k in 0..span {
            let s = s0 + k as i64;
            let wk = weight(algo, (c - s as f32) / fs);
            t.idx[d * span + k] = s.clamp(0, src as i64 - 1) as usize;
            t.w[d * span + k] = wk;
            ws += wk;
        }
        t.wsum[d] = ws;
    }
    t
}

#[allow(clippy::too_many_arguments)]
fn resize_from_raw(raw: &[u8], sw: usize, sh: usize, dw: usize, dh: usize, algo: Algorithm, aa: f32, pm: u8) -> Vec<u16> {
    let bpr = sw.div_ceil(8);
    let a: i32 = if algo == Algorithm::Lanczos { 3 } else { 2 };
    let ratio_x = dw as f32 / sw as f32;
    let ratio_y = dh as f32 / sh as f32;
    let fs_x = (1.0f32).max(1.0 / ratio_x) * aa;
    let fs_y = (1.0f32).max(1.0 / ratio_y) * aa;
    let sup_x = ((a as f32 * fs_x) as f64).ceil() as i64;
    let sup_y = ((a as f32 * fs_y) as f64).ceil() as i64;
    let tx = build_taps(sw, dw, algo, ratio_x, fs_x, sup_x);
    let ty = build_taps(sh, dh, algo, ratio_y, fs_y, sup_y);

    // horizontal pass: one unpacked source row → dw pixels
    let mut tmp = vec![0u16; dw * sh];
    tmp.par_chunks_mut(dw).enumerate().for_each(|(y, out)| {
        let rowb = &raw[y * bpr..y * bpr + bpr];
        let row: Vec<f32> = (0..sw)
            .map(|x| {
                let bit = (rowb[x >> 3] >> (7 - (x & 7))) & 1;
                // pipeline convention: 1.0 = paper
                if pm == 0 { if bit == 0 { 1.0 } else { 0.0 } } else if bit == 1 { 1.0 } else { 0.0 }
            })
            .collect();
        for (x, o) in out.iter_mut().enumerate() {
            let base = x * tx.span;
            let mut sum = 0.0f32;
            for k in 0..tx.span {
                sum += row[tx.idx[base + k]] * tx.w[base + k];
            }
            let ws = tx.wsum[x];
            *o = if ws == 0.0 { 0 } else { f2s(sum / ws) };
        }
    });

    // vertical pass: accumulate source rows in tap order
    let mut dst = vec![0u16; dw * dh];
    dst.par_chunks_mut(dw).enumerate().for_each(|(y, out)| {
        let base = y * ty.span;
        let ws = ty.wsum[y];
        let mut acc = vec![0.0f32; dw];
        for k in 0..ty.span {
            let src_row = &tmp[ty.idx[base + k] * dw..ty.idx[base + k] * dw + dw];
            let wk = ty.w[base + k];
            for (a, &s) in acc.iter_mut().zip(src_row) {
                *a += s2f(s) * wk;
            }
        }
        if ws == 0.0 {
            out.fill(0);
        } else {
            for (o, a) in out.iter_mut().zip(&acc) {
                *o = f2s(a / ws);
            }
        }
    });
    dst
}

fn resize_u16(src: &[u16], (sw, sh): (usize, usize), (dw, dh): (usize, usize), algo: Algorithm, aa: f32) -> Vec<u16> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let a: i32 = if algo == Algorithm::Lanczos { 3 } else { 2 };
    let ratio_x = dw as f32 / sw as f32;
    let ratio_y = dh as f32 / sh as f32;
    let fs_x = (1.0f32).max(1.0 / ratio_x) * aa;
    let fs_y = (1.0f32).max(1.0 / ratio_y) * aa;
    let sup_x = ((a as f32 * fs_x) as f64).ceil() as i64;
    let sup_y = ((a as f32 * fs_y) as f64).ceil() as i64;
    let tx = build_taps(sw, dw, algo, ratio_x, fs_x, sup_x);
    let ty = build_taps(sh, dh, algo, ratio_y, fs_y, sup_y);

    let mut tmp = vec![0u16; dw * sh];
    tmp.par_chunks_mut(dw).enumerate().for_each(|(y, out)| {
        let row = &src[y * sw..y * sw + sw];
        for (x, o) in out.iter_mut().enumerate() {
            let base = x * tx.span;
            let mut sum = 0.0f32;
            for k in 0..tx.span {
                sum += s2f(row[tx.idx[base + k]]) * tx.w[base + k];
            }
            let ws = tx.wsum[x];
            *o = if ws == 0.0 { 0 } else { f2s(sum / ws) };
        }
    });

    let mut dst = vec![0u16; dw * dh];
    dst.par_chunks_mut(dw).enumerate().for_each(|(y, out)| {
        let base = y * ty.span;
        let ws = ty.wsum[y];
        let mut acc = vec![0.0f32; dw];
        for k in 0..ty.span {
            let src_row = &tmp[ty.idx[base + k] * dw..ty.idx[base + k] * dw + dw];
            let wk = ty.w[base + k];
            for (a, &s) in acc.iter_mut().zip(src_row) {
                *a += s2f(s) * wk;
            }
        }
        if ws == 0.0 {
            out.fill(0);
        } else {
            for (o, a) in out.iter_mut().zip(&acc) {
                *o = f2s(a / ws);
            }
        }
    });
    dst
}

// ── Rotation ────────────────────────────────────────────────────────────

fn rotate_bicubic(src: &[u16], w: usize, h: usize, degrees: f64) -> (Vec<u16>, usize, usize) {
    let rad = degrees.to_radians();
    let (cos_a, sin_a) = (rad.cos(), rad.sin());
    let nw = (w as f64 * cos_a.abs() + h as f64 * sin_a.abs()).ceil() as usize;
    let nh = (w as f64 * sin_a.abs() + h as f64 * cos_a.abs()).ceil() as usize;
    let (cxs, cys) = ((w as f64 - 1.0) / 2.0, (h as f64 - 1.0) / 2.0);
    let (cxd, cyd) = ((nw as f64 - 1.0) / 2.0, (nh as f64 - 1.0) / 2.0);
    let (cos_i, sin_i) = ((-rad).cos(), (-rad).sin());
    let (wi, hi) = (w as i64, h as i64);

    // Outside the source the nearest edge pixel is repeated, for a band of EDGE_BAND pixels,
    // not blended with paper: the replaced draw is clipped to the original rectangle
    // (`write::EditKind::Replace::clip_to_source`), so the edges stay as solid as in the
    // original right up to the clip, and the band never shows. Beyond it: paper.
    const EDGE_BAND: f64 = 3.0;
    let mut dst = vec![u16::MAX; nw * nh]; // paper
    dst.par_chunks_mut(nw).enumerate().for_each(|(dy, out)| {
        let yr = dy as f64 - cyd;
        let mut wx = [0f32; 4];
        let mut wy = [0f32; 4];
        for (dx, o) in out.iter_mut().enumerate() {
            let xr = dx as f64 - cxd;
            let sx = cos_i * xr - sin_i * yr + cxs;
            let sy = sin_i * xr + cos_i * yr + cys;
            // pixel centres are at integer coordinates: the source covers −0.5 .. w − 0.5
            if sx < -0.5 - EDGE_BAND || sx >= w as f64 - 0.5 + EDGE_BAND || sy < -0.5 - EDGE_BAND || sy >= h as f64 - 0.5 + EDGE_BAND {
                continue;
            }
            let ix = sx.floor() as i64;
            let iy = sy.floor() as i64;
            let fx = (sx - ix as f64) as f32;
            let fy = (sy - iy as f64) as f32;
            wx[0] = mitchell_w(fx + 1.0, 0.0, 0.5);
            wx[1] = mitchell_w(fx, 0.0, 0.5);
            wx[2] = mitchell_w(1.0 - fx, 0.0, 0.5);
            wx[3] = mitchell_w(2.0 - fx, 0.0, 0.5);
            wy[0] = mitchell_w(fy + 1.0, 0.0, 0.5);
            wy[1] = mitchell_w(fy, 0.0, 0.5);
            wy[2] = mitchell_w(1.0 - fy, 0.0, 0.5);
            wy[3] = mitchell_w(2.0 - fy, 0.0, 0.5);
            let mut val = 0.0f32;
            let mut ws = 0.0f32;
            for jy in -1i64..=2 {
                let wyv = wy[(jy + 1) as usize];
                let py = iy + jy;
                for jx in -1i64..=2 {
                    let wgt = wyv * wx[(jx + 1) as usize];
                    let px = ix + jx;
                    let sv = s2f(src[(py.clamp(0, hi - 1) * wi + px.clamp(0, wi - 1)) as usize]);
                    val += sv * wgt;
                    ws += wgt;
                }
            }
            *o = if ws == 0.0 { u16::MAX } else { f2s(val / ws) };
        }
    });
    (dst, nw, nh)
}

// ── Post-processing ─────────────────────────────────────────────────────

#[derive(Default, Clone, Copy)]
struct BlockStats {
    mean: f32,
    black_density: f32,
    transition_rate: f32,
    run_mean: f32,
    run_cv: f32,
}

fn analyze_block(img: &[u16], w: usize, h: usize, x0: i64, y0: i64, bw: i64, bh: i64) -> BlockStats {
    let xs = x0.max(0) as usize;
    let ys = y0.max(0) as usize;
    let xe = (x0 + bw).min(w as i64).max(0) as usize;
    let ye = (y0 + bh).min(h as i64).max(0) as usize;
    let mut s = BlockStats::default();
    if xs >= xe || ys >= ye {
        s.mean = 1.0;
        s.run_mean = 999.0;
        s.run_cv = 1.0;
        return s;
    }
    let bit = |v: u16| -> i32 { ((v as u32) < S_HALF) as i32 };
    let mut sum: i64 = 0;
    let (mut count, mut transitions, mut comparisons) = (0i64, 0i64, 0i64);
    let (mut run_count, mut run_sum, mut run_sq): (i32, i32, i32) = (0, 0, 0);
    for y in ys..ye {
        let row = &img[y * w..y * w + w];
        let mut prev = bit(row[xs]);
        let mut cur = 1i32;
        for &v in &row[xs..xe] {
            sum += v as i64;
            count += 1;
        }
        for &v in &row[xs + 1..xe] {
            let b = bit(v);
            if b != prev {
                transitions += 1;
                run_count += 1;
                run_sum += cur;
                run_sq += cur * cur;
                cur = 1;
            } else {
                cur += 1;
            }
            comparisons += 1;
            prev = b;
        }
        run_count += 1;
        run_sum += cur;
        run_sq += cur * cur;
    }
    for x in xs..xe {
        let mut prev = bit(img[ys * w + x]);
        for y in ys + 1..ye {
            let b = bit(img[y * w + x]);
            if b != prev {
                transitions += 1;
            }
            comparisons += 1;
            prev = b;
        }
    }
    s.mean = if count == 0 { 1.0 } else { sum as f32 / count as f32 * S_INV };
    s.black_density = 1.0 - s.mean;
    s.transition_rate = if comparisons == 0 { 0.0 } else { transitions as f32 / comparisons as f32 };
    if run_count > 0 {
        s.run_mean = run_sum as f32 / run_count as f32;
        let mean_sq = run_sq as f32 / run_count as f32;
        let std = ((0.0f32).max(mean_sq - s.run_mean * s.run_mean) as f64).sqrt() as f32;
        s.run_cv = if s.run_mean > 0.0 { std / s.run_mean } else { 1.0 };
    } else {
        s.run_mean = 999.0;
        s.run_cv = 1.0;
    }
    s
}

fn risk_score(s: &BlockStats) -> f32 {
    let d = s.black_density;
    if !(0.22..=0.78).contains(&d) || s.run_cv > 0.60 || !(0.12..=0.60).contains(&s.transition_rate) {
        return 0.0;
    }
    let risk = expf(-0.5 * sq((d - 0.5) / 0.13))
        * expf(-0.5 * sq((s.transition_rate - 0.33) / 0.12))
        * expf(-0.5 * sq((s.run_mean - 5.0) / 1.6))
        * clamp01(1.0 - (1.0f32).min(s.run_cv / 0.45));
    clamp01((clamp01(risk) as f64).powf(0.85) as f32)
}

fn blur_risk(s: &BlockStats) -> f32 {
    let d = s.black_density;
    if !(0.25..=0.75).contains(&d) || !(0.15..=0.55).contains(&s.transition_rate) || s.run_cv > 0.55 {
        return 0.0;
    }
    let risk = expf(-0.5 * sq((d - 0.5) / 0.14))
        * expf(-0.5 * sq((s.transition_rate - 0.33) / 0.12))
        * expf(-0.5 * sq((s.run_mean - 5.0) / 1.8))
        * clamp01(1.0 - (1.0f32).min(s.run_cv / 0.45));
    clamp01((clamp01(risk) as f64).powf(0.85) as f32)
}

fn smooth_grid(grid: &mut [f32], w: usize, h: usize, passes: usize) {
    let mut tmp = vec![0f32; grid.len()];
    for _ in 0..passes {
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut wsum) = (0f32, 0f32);
                for j in -1i64..=1 {
                    let yy = (y as i64 + j).clamp(0, h as i64 - 1) as usize;
                    for i in -1i64..=1 {
                        let xx = (x as i64 + i).clamp(0, w as i64 - 1) as usize;
                        let wt = if i == 0 && j == 0 { 4.0 } else if i == 0 || j == 0 { 2.0 } else { 1.0 };
                        sum += grid[yy * w + xx] * wt;
                        wsum += wt;
                    }
                }
                tmp[y * w + x] = sum / wsum;
            }
        }
        grid.copy_from_slice(&tmp);
    }
}

#[inline]
fn sample_grid(grid: &[f32], gw: usize, gh: usize, step: usize, x: f32, y: f32) -> f32 {
    let gx = (0.0f32).max((gw as f32 - 1.0).min(x / step as f32));
    let gy = (0.0f32).max((gh as f32 - 1.0).min(y / step as f32));
    let x0 = gx as usize;
    let y0 = gy as usize;
    let x1 = (gw - 1).min(x0 + 1);
    let y1 = (gh - 1).min(y0 + 1);
    let tx = gx - x0 as f32;
    let ty = gy - y0 as f32;
    let a = grid[y0 * gw + x0] + tx * (grid[y0 * gw + x1] - grid[y0 * gw + x0]);
    let b = grid[y1 * gw + x0] + tx * (grid[y1 * gw + x1] - grid[y1 * gw + x0]);
    a + ty * (b - a)
}

fn risk_image(grid: &[f32], gw: usize, gh: usize, step: usize, w: usize, h: usize) -> GrayImage {
    let mut pixels = vec![0u8; w * h];
    for y in 0..h {
        for x in 0..w {
            let r = clamp01(sample_grid(grid, gw, gh, step, x as f32, y as f32));
            pixels[y * w + x] = (255 - java_round(((r as f64).powf(0.45f32 as f64) as f32) * 255.0)) as u8;
        }
    }
    GrayImage { width: w as u32, height: h as u32, pixels }
}

#[allow(clippy::too_many_arguments)]
fn post_process(img: &mut [u16], w: usize, h: usize, aa_min: f32, aa_max: f32, black_lift: f32, seed: i64, perturb: bool, maps: bool) -> RiskMaps {
    const BLOCK: i64 = 32;
    const STEP: usize = 16;
    let gw = 1.max((w - 1) / STEP + 1);
    let gh = 1.max((h - 1) / STEP + 1);
    let half = BLOCK / 2;
    let max_offset = 0.28f32;
    let threshold = 0.58f32;

    // phase 1 (parallel, deterministic): block statistics
    let stats: Vec<(f32, f32)> = (0..gh)
        .into_par_iter()
        .flat_map_iter(|gy| {
            let img: &[u16] = img;
            let cy = (h - 1).min(gy * STEP) as i64;
            (0..gw).map(move |gx| {
                let cx = (w - 1).min(gx * STEP) as i64;
                let s = analyze_block(img, w, h, cx - half, cy - half, BLOCK, BLOCK);
                (blur_risk(&s), if perturb { risk_score(&s) } else { 0.0 })
            })
        })
        .collect();
    let mut blur: Vec<f32> = stats.iter().map(|s| s.0).collect();
    let mut prisk: Vec<f32> = stats.iter().map(|s| s.1).collect();
    let mut odx = vec![0f32; gw * gh];
    let mut ody = vec![0f32; gw * gh];

    // phase 2 (sequential): random offsets in row-major order
    if perturb {
        let mut rng = JavaRandom::new(seed);
        for idx in 0..gw * gh {
            let pr = prisk[idx];
            if pr >= threshold {
                let amp = max_offset.min(max_offset * ((pr - threshold) / (1.0 - threshold)));
                let a = rng.next_double() * std::f64::consts::PI * 2.0;
                odx[idx] = (a.cos() * amp as f64) as f32;
                ody[idx] = (a.sin() * amp as f64) as f32;
            }
        }
    }

    smooth_grid(&mut blur, gw, gh, 2);
    if perturb {
        smooth_grid(&mut prisk, gw, gh, 2);
        smooth_grid(&mut odx, gw, gh, 2);
        smooth_grid(&mut ody, gw, gh, 2);
    }

    let mut maps_out = RiskMaps::default();
    if maps {
        maps_out.blur = Some(risk_image(&blur, gw, gh, STEP, w, h));
    }

    if aa_max - aa_min > 0.01 {
        let radius = 2.max(java_round((aa_max - aa_min) * 5.0)) as usize;
        apply_risk_blur(img, w, h, &blur, gw, gh, STEP, radius);
    }
    if black_lift > 0.001 {
        apply_black_lift(img, w, h, &blur, gw, gh, STEP, black_lift);
    }
    if perturb {
        if maps {
            maps_out.pattern = Some(risk_image(&prisk, gw, gh, STEP, w, h));
        }
        apply_warp(img, w, h, &prisk, &odx, &ody, gw, gh, STEP);
    }
    maps_out
}

#[allow(clippy::too_many_arguments)]
fn apply_risk_blur(img: &mut [u16], w: usize, h: usize, grid: &[f32], gw: usize, gh: usize, step: usize, radius: usize) {
    // horizontal box blur (running sum), per row
    let mut buf = vec![0u16; w * h];
    buf.par_chunks_mut(w).zip(img.par_chunks(w)).for_each(|(out, row)| {
        let init_end = radius.min(w - 1);
        let mut run: i64 = row[..=init_end].iter().map(|&v| v as i64).sum();
        for x in 0..w {
            let add = x + radius;
            if add > init_end && add < w {
                run += row[add] as i64;
            }
            if x > radius {
                run -= row[x - radius - 1] as i64;
            }
            let left = x.saturating_sub(radius);
            let right = (w - 1).min(x + radius);
            out[x] = (run / (right - left + 1) as i64) as u16;
        }
    });
    // vertical box blur + risk-weighted blend, per column
    let blended: Vec<(usize, Vec<u16>)> = (0..w)
        .into_par_iter()
        .map(|x| {
            let init_end = radius.min(h - 1);
            let mut run: i64 = (0..=init_end).map(|y| buf[y * w + x] as i64).sum();
            let mut col = vec![0u16; h];
            for (y, c) in col.iter_mut().enumerate() {
                let add = y + radius;
                if add > init_end && add < h {
                    run += buf[add * w + x] as i64;
                }
                if y > radius {
                    run -= buf[(y - radius - 1) * w + x] as i64;
                }
                let top = y.saturating_sub(radius);
                let bottom = (h - 1).min(y + radius);
                let blurred = (run / (bottom - top + 1) as i64) as u16;
                let risk = sample_grid(grid, gw, gh, step, x as f32, y as f32);
                let orig = img[y * w + x];
                *c = if risk > 0.001 { f2s(s2f(orig) * (1.0 - risk) + s2f(blurred) * risk) } else { orig };
            }
            (x, col)
        })
        .collect();
    for (x, col) in blended {
        for (y, v) in col.into_iter().enumerate() {
            img[y * w + x] = v;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_black_lift(img: &mut [u16], w: usize, h: usize, grid: &[f32], gw: usize, gh: usize, step: usize, lift: f32) {
    // sequential: reads neighbours already modified in place (as in Java)
    for y in 0..h {
        for x in 0..w {
            let idx = y * w + x;
            let v = s2f(img[idx]);
            if v > 0.0 && v < 0.30 {
                let risk = sample_grid(grid, gw, gh, step, x as f32, y as f32);
                if risk > 0.0 {
                    let mut max_n = 0f32;
                    for dy in -1i64..=1 {
                        let ny = y as i64 + dy;
                        if ny < 0 || ny >= h as i64 {
                            continue;
                        }
                        for dx in -1i64..=1 {
                            if dx == 0 && dy == 0 {
                                continue;
                            }
                            let nx = x as i64 + dx;
                            if nx >= 0 && nx < w as i64 {
                                let nv = s2f(img[ny as usize * w + nx as usize]);
                                if nv > max_n {
                                    max_n = nv;
                                }
                            }
                        }
                    }
                    let edge = max_n - v;
                    if edge > 0.05 {
                        let ef = (1.0f32).min((edge - 0.05) / 0.20);
                        img[idx] = f2s(v + lift * risk * ef * (1.0 - v / 0.30));
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_warp(img: &mut [u16], w: usize, h: usize, grid: &[f32], dx: &[f32], dy: &[f32], gw: usize, gh: usize, step: usize) {
    // sequential with a ring buffer of the last 4 original rows (as in Java)
    const BACK: usize = 4;
    let mut ring = vec![vec![0u16; w]; BACK];
    ring[0].copy_from_slice(&img[0..w]);
    let sample = |ring: &Vec<Vec<u16>>, img: &[u16], x: i64, row: i64, cur: usize| -> f32 {
        let x = x.clamp(0, w as i64 - 1) as usize;
        let row = row.clamp(0, h as i64 - 1) as usize;
        if row <= cur && cur - row < BACK { s2f(ring[row % BACK][x]) } else { s2f(img[row * w + x]) }
    };
    for y in 0..h {
        let slot = y % BACK;
        if y > 0 {
            ring[slot].copy_from_slice(&img[y * w..y * w + w]);
        }
        for x in 0..w {
            let risk = sample_grid(grid, gw, gh, step, x as f32, y as f32);
            if risk <= 0.01 {
                continue;
            }
            let ddx = sample_grid(dx, gw, gh, step, x as f32, y as f32);
            let ddy = sample_grid(dy, gw, gh, step, x as f32, y as f32);
            let sx = (0.0f32).max((w as f32 - 1.0).min(x as f32 + ddx * risk));
            let sy = (0.0f32).max((h as f32 - 1.0).min(y as f32 + ddy * risk));
            let x0 = (sx as f64).floor() as i64;
            let y0 = (sy as f64).floor() as i64;
            let x1 = (w as i64 - 1).min(x0 + 1);
            let y1 = (h as i64 - 1).min(y0 + 1);
            let tx = sx - x0 as f32;
            let ty = sy - y0 as f32;
            let v00 = sample(&ring, img, x0, y0, y);
            let v10 = sample(&ring, img, x1, y0, y);
            let v01 = sample(&ring, img, x0, y1, y);
            let v11 = sample(&ring, img, x1, y1, y);
            let a = v00 + tx * (v10 - v00);
            let b = v01 + tx * (v11 - v01);
            img[y * w + x] = f2s(a + ty * (b - a));
        }
    }
}

// ── Dithering ───────────────────────────────────────────────────────────

fn dither_decorr3(img: &[u16], w: usize, h: usize, jitter: f32, seed: i64, block: usize) -> Vec<bool> {
    let mut err_cur = vec![0f32; w];
    let mut err_next = vec![0f32; w];
    let mut out = vec![false; w * h];
    let mut rng = SplittableRandom::new(seed);

    let weight_jitter = 0.18f32;
    let err_noise = 0.10f32;
    let block_bias_amp = 0.035f32;
    let (hl_start, hl_end, hl_boost) = (0.970f32, 0.995f32, 0.08f32);

    let bn_size = BLUE_NOISE_TILE_SIZE;
    let tile = blue_tile();
    let bn_mask = bn_size - 1;
    let bn_off_x = rng.next_int(bn_size as i32) as usize;
    let bn_off_y = rng.next_int(bn_size as i32) as usize;
    let bn_amp = 0.20f32;

    let blocks_x = w.div_ceil(block);
    let blocks_y = h.div_ceil(block);
    let block_bias: Vec<f32> = (0..blocks_x * blocks_y).map(|_| rng_float(&mut rng) * block_bias_amp).collect();

    const Q: [[f32; 4]; 3] = [
        [7.0 / 16.0, 3.0 / 16.0, 5.0 / 16.0, 1.0 / 16.0],
        [7.0 / 16.0, 5.0 / 16.0, 1.0 / 16.0, 3.0 / 16.0],
        [7.0 / 16.0, 1.0 / 16.0, 5.0 / 16.0, 3.0 / 16.0],
    ];

    for y in 0..h {
        let ltr = y % 2 == 0;
        let row_bias = rng_float(&mut rng) * 0.010;
        let xd: i64 = if ltr { 1 } else { -1 };
        for step in 0..w {
            let x = if ltr { step } else { w - 1 - step };
            let idx = y * w + x;
            let orig = s2f(img[idx]);
            let val = (1.0 - orig) + err_cur[x];
            let b_bias = block_bias[(y / block) * blocks_x + (x / block)];

            let ambiguity = 1.0 - (1.0f32).min((val - 0.5).abs() / 0.20);
            let local_jitter = jitter * ambiguity;

            let mut thr = 0.5 + row_bias + b_bias;
            if local_jitter > 0.0 {
                thr += rng_float(&mut rng) * local_jitter;
            }
            let edgeness = 4.0 * orig * (1.0 - orig);
            let bn = tile[((y + bn_off_y) & bn_mask) * bn_size + ((x + bn_off_x) & bn_mask)] - 0.5;
            thr += bn * bn_amp * edgeness;
            if orig > hl_start {
                let ht = clamp01((orig - hl_start) / (hl_end - hl_start));
                thr += ht * ht * hl_boost;
            }
            thr = clamp01(thr);

            let black = val >= thr;
            out[idx] = black;
            let e = val - if black { 1.0 } else { 0.0 };
            let diff = e - e * err_noise * rng_float(&mut rng);

            let couple = rng.next_int(3) as usize;
            let qi = rng.next_int(4) as usize;
            let mut wf = Q[couple][qi % 4];
            let mut wb = Q[couple][(qi + 1) % 4];
            let mut wd = Q[couple][(qi + 2) % 4];
            let mut wdf = Q[couple][(qi + 3) % 4];
            wf += rng_float(&mut rng) * weight_jitter * wf;
            wb += rng_float(&mut rng) * weight_jitter * wb;
            wd += rng_float(&mut rng) * weight_jitter * wd;
            wdf += rng_float(&mut rng) * weight_jitter * wdf;
            wf = wf.max(0.01);
            wb = wb.max(0.01);
            wd = wd.max(0.01);
            wdf = wdf.max(0.01);
            let ws = wf + wb + wd + wdf;
            wf /= ws;
            wb /= ws;
            wd /= ws;
            wdf /= ws;

            let fwd = x as i64 + xd;
            let back = x as i64 - xd;
            if fwd >= 0 && fwd < w as i64 {
                err_cur[fwd as usize] += diff * wf;
            }
            if y + 1 < h {
                if back >= 0 && back < w as i64 {
                    err_next[back as usize] += diff * wb;
                }
                err_next[x] += diff * wd;
                if fwd >= 0 && fwd < w as i64 {
                    err_next[fwd as usize] += diff * wdf;
                }
            }
        }
        std::mem::swap(&mut err_cur, &mut err_next);
        err_next.fill(0.0);
    }
    out
}

fn dither_blue_noise(img: &[u16], w: usize, h: usize, seed: i64) -> Vec<bool> {
    let size = BLUE_NOISE_TILE_SIZE;
    let tile = blue_tile();
    let mut rng = JavaRandom::new(seed);
    let off_x = rng.next_int(size as i32) as usize;
    let off_y = rng.next_int(size as i32) as usize;
    let mask = size - 1;
    let mut out = vec![false; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let tile_row = ((y + off_y) & mask) * size;
        for (x, o) in row.iter_mut().enumerate() {
            let gray = s2f(img[y * w + x]);
            *o = gray < 0.985 && (1.0 - gray) >= tile[tile_row + ((x + off_x) & mask)];
        }
    });
    out
}

// ── Blue-noise tile (void and cluster, seed 42, cached) ─────────────────

fn blue_tile() -> &'static [f32] {
    static TILE: OnceLock<Vec<f32>> = OnceLock::new();
    TILE.get_or_init(|| generate_blue_noise_tile(BLUE_NOISE_TILE_SIZE, 42))
}

fn add_energy(en: &mut [f32], sz: usize, pos: usize, inv_s2: f32, r: i64, sign: f32) {
    let (px, py) = ((pos % sz) as i64, (pos / sz) as i64);
    let s = sz as i64;
    for dy in -r..=r {
        let ny = ((py + dy) % s + s) % s;
        let dy2 = (dy * dy) as f32;
        let ro = (ny * s) as usize;
        for dx in -r..=r {
            let nx = (((px + dx) % s + s) % s) as usize;
            en[ro + nx] += sign * expf(((dx * dx) as f32 + dy2) * inv_s2);
        }
    }
}

fn generate_blue_noise_tile(size: usize, seed: i64) -> Vec<f32> {
    let n = size * size;
    let mut rng = JavaRandom::new(seed);
    let sigma = 1.9f32;
    let fr = 6i64;
    let inv_s2 = -0.5 / (sigma * sigma);

    let mut bin = vec![false; n];
    let init = n / 10;
    let mut placed = 0;
    while placed < init {
        let p = rng.next_int(n as i32) as usize;
        if !bin[p] {
            bin[p] = true;
            placed += 1;
        }
    }
    let mut en = vec![0f32; n];
    for (i, &on) in bin.iter().enumerate() {
        if on {
            add_energy(&mut en, size, i, inv_s2, fr, 1.0);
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
        let cl = tightest(&bin, &en);
        bin[cl] = false;
        add_energy(&mut en, size, cl, inv_s2, fr, -1.0);
        let vo = largest_void(&bin, &en);
        if vo == cl {
            bin[cl] = true;
            add_energy(&mut en, size, cl, inv_s2, fr, 1.0);
            break;
        }
        bin[vo] = true;
        add_energy(&mut en, size, vo, inv_s2, fr, 1.0);
    }

    let conv = bin.clone();
    let conv_e = en.clone();
    let cc = conv.iter().filter(|&&b| b).count();
    let mut rank = vec![-1i64; n];
    for r in (0..cc).rev() {
        let b = tightest(&bin, &en);
        bin[b] = false;
        rank[b] = r as i64;
        add_energy(&mut en, size, b, inv_s2, fr, -1.0);
    }
    bin.copy_from_slice(&conv);
    en.copy_from_slice(&conv_e);
    for r in cc..n {
        let b = largest_void(&bin, &en);
        bin[b] = true;
        rank[b] = r as i64;
        add_energy(&mut en, size, b, inv_s2, fr, 1.0);
    }
    let inv = 1.0f32 / n as f32;
    rank.iter().map(|&r| (r as f32 + 0.5) * inv).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checker(w: u32, h: u32, cell: u32) -> Bitmap {
        let mut b = Bitmap::blank(w, h, 0);
        for y in 0..h {
            for x in 0..w {
                b.set_black(x, y, (x / cell + y / cell) % 2 == 0);
            }
        }
        b
    }

    #[test]
    fn f2s_s2f_round_trip() {
        assert_eq!(f2s(1.0), 65535);
        assert_eq!(f2s(0.0), 0);
        assert_eq!(f2s(2.0), 65535);
        assert_eq!(f2s(-1.0), 0);
        assert_eq!(f2s(s2f(12345)), 12345);
    }

    #[test]
    fn kernels_are_normalised_at_zero() {
        assert_eq!(weight(Algorithm::Lanczos, 0.0), 1.0);
        assert!((weight(Algorithm::Mitchell, 0.0) - 8.0 / 9.0).abs() < 1e-6);
        assert_eq!(weight(Algorithm::Bicubic, 2.5), 0.0);
        assert_eq!(lanczos_w(3.0, 3), 0.0);
    }

    #[test]
    fn narrower_mitchell_filter_steepens_a_resampled_bitmap_edge() {
        let mut src = Bitmap::blank(16, 4, 0);
        for y in 0..4 {
            for x in 0..8 {
                src.set_black(x, y, true);
            }
        }
        let resample = |aa| resize_from_raw(&src.data, 16, 4, 8, 4, Algorithm::Mitchell, aa, 0);
        let standard = resample(1.0);
        let narrowed = resample(0.75);
        assert!(narrowed[3] < standard[3], "dark side of the edge");
        assert!(narrowed[4] > standard[4], "light side of the edge");
    }

    #[test]
    fn resize_keeps_size_photometric_and_coverage() {
        let src = checker(400, 300, 20);
        for algo in [Algorithm::Lanczos, Algorithm::Bicubic, Algorithm::Mitchell, Algorithm::BSpline] {
            for dither in [DitherMode::BlueNoise, DitherMode::Decorr3] {
                let p = Params { algorithm: algo, dither_mode: dither, anti_alias_max: 1.1, ..Params::default() };
                let out = resize(&src, 271, 203, &p).bitmap;
                assert_eq!((out.width, out.height, out.photometric), (271, 203, 0));
                let cov = out.count_black() as f64 / (271.0 * 203.0);
                assert!((cov - 0.5).abs() < 0.08, "{algo:?} {dither:?} coverage {cov}");
            }
        }
    }

    #[test]
    fn blank_page_stays_blank() {
        let src = Bitmap::blank(300, 200, 1);
        let out = resize(&src, 203, 135, &Params { dither_mode: DitherMode::BlueNoise, ..Params::default() }).bitmap;
        assert_eq!(out.count_black(), 0);
        assert_eq!(out.photometric, 1);
    }

    #[test]
    fn deterministic_output() {
        let src = checker(200, 200, 7);
        let p = Params { algorithm: Algorithm::Mitchell, dither_mode: DitherMode::Decorr3, ..Params::default() };
        assert_eq!(resize(&src, 150, 150, &p).bitmap, resize(&src, 150, 150, &p).bitmap);
    }

    #[test]
    fn rotation_grows_canvas() {
        let src = checker(100, 50, 10);
        let p = Params { rotation_degrees: 90.0, dither_mode: DitherMode::BlueNoise, ..Params::default() };
        let out = resize(&src, 100, 50, &p).bitmap;
        // like Java: cos(90°) is not exactly 0, so ceil() can add one pixel
        assert!((50..=51).contains(&out.width) && (100..=101).contains(&out.height), "{}x{}", out.width, out.height);
    }

    #[test]
    fn copydot_keeps_size_photometric_and_coverage() {
        let src = checker(400, 300, 20);
        for pm in [0u8, 1] {
            let mut s = src.clone();
            if pm == 1 {
                s = Bitmap::from_bools(&(0..300).flat_map(|y| (0..400).map(move |x| (x, y))).map(|(x, y)| src.is_black(x, y)).collect::<Vec<_>>(), 400, 300, 1);
            }
            let p = Params { algorithm: Algorithm::Copydot, ..Params::default() };
            let out = resize(&s, 271, 203, &p).bitmap;
            assert_eq!((out.width, out.height, out.photometric), (271, 203, pm));
            let cov = out.count_black() as f64 / (271.0 * 203.0);
            assert!((cov - 0.5).abs() < 0.05, "photometric {pm}: coverage {cov}");
        }
        // rotated draws: rotation + dithering at the source size, then Copydot (canvas turns)
        let p = Params { algorithm: Algorithm::Copydot, rotation_degrees: 90.0, ..Params::default() };
        let out = resize(&checker(200, 100, 20), 100, 50, &p).bitmap;
        assert!((50..=51).contains(&out.width) && (100..=101).contains(&out.height), "{}x{}", out.width, out.height);
        let cov = out.count_black() as f64 / (out.width as f64 * out.height as f64);
        assert!((cov - 0.5).abs() < 0.06, "rotated coverage {cov}");
    }

    #[test]
    fn blue_tile_is_a_permutation() {
        let t = blue_tile();
        let mut ranks: Vec<usize> = t.iter().map(|v| (v * 4096.0 - 0.5).round() as usize).collect();
        ranks.sort();
        assert_eq!(ranks, (0..4096).collect::<Vec<_>>());
    }
}
