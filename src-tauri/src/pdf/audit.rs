//! Structural audit of the saved PDF (always on, also without the conformance check).
//!
//! The file just written is loaded again from disk and walked by the scanner, which lists every
//! image draw as the file really has it (`scan::DrawRecord`). That list is compared, page by
//! page and in drawing order, with the one of the original, using only the settings: nothing
//! comes from the plan the rewrite followed, so a slip of the writer (or of the serializer)
//! is caught here instead of at the press. Per draw:
//!
//! - **placement**: same page-space box (centre and size within a machine pixel);
//! - **resolution**: a resampled image is at the printer dpi on both page axes (catches swapped
//!   axes or a wrong dpi that a box check alone would miss);
//! - **removal**: a draw may only disappear when it is outside the trim box and the removal of
//!   bleed strips is on;
//! - **samples**: same size means the same pixels, unless a setting changes them (holes, a
//!   grayscale split, a CalGray remap, a resample that kept the pixel count);
//! - **colour**: same colour space (DeviceGray only with «Converti in DeviceGray»; spot colours
//!   never change), Indexed palettes change only on pure black entries;
//! - **polarity**: the sample value that prints dark stays the same (stencils: the painted value);
//! - **stencil fill**: a coloured fill never changes; a black one only to the K value or to
//!   DeviceGray as the settings ask; overprint is never lost or added.
//!
//! A failure blocks the save (fail-fast) like a failed image.

use super::color::{Fill, Space};
use super::colorspace::ColorSpaceInfo;
use super::geom::{Affine, Rect};
use super::scan::{self, DrawRecord};
use crate::settings::Settings;
use std::collections::BTreeMap;

/// What the settings allow the job to change.
#[derive(Clone, Debug)]
pub struct AuditRules {
    pub enable_resize: bool,
    pub remove_outside_trim: bool,
    pub grayscale: bool,
    pub lighten_solid_blacks: bool,
    /// «Inchiostro K» on, with its value (1.0 when off).
    pub rewrite_black: bool,
    pub black_level: f64,
    pub device_gray: bool,
}

impl AuditRules {
    pub fn from_settings(s: &Settings) -> Self {
        let rewrite_black = s.rewrites_black();
        Self {
            enable_resize: s.enable_resize,
            remove_outside_trim: s.enable_remove_strips,
            grayscale: s.grayscale,
            lighten_solid_blacks: s.lighten_solid_blacks && s.black_coverage < 1.0,
            rewrite_black,
            black_level: if rewrite_black { f64::from(s.mask_black_level.clamp(0.0, 1.0)) } else { 1.0 },
            device_gray: s.device_gray,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AuditFailure {
    pub page: u32,
    pub detail: String,
}

/// What the audit saw (for the log).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AuditStats {
    pub draws_original: usize,
    pub draws_saved: usize,
    pub removed: usize,
    pub resampled: usize,
    pub split: usize,
}

/// Largest distance between the centres of the original and the saved box (pt).
const CENTRE_TOL_PT: f64 = 0.25;
/// Size tolerance for draws at an arbitrary angle (their canvas grows to whole pixels).
const ROTATED_SIZE_TOL_PT: f64 = 0.75;
/// Relative tolerance on the printer dpi of a resampled image (the matrix is written with
/// a few decimals).
const RES_REL_TOL: f64 = 0.005;
/// Two values of a fill or a palette entry are the same colour.
const COLOUR_EPS: f64 = 0.01;
/// The two sample values of a 1-bit image must differ at least this much in lightness.
const MIN_CONTRAST: f64 = 0.02;
/// Lightness of a palette colour that may become paper in DeviceGray (white within ~3 %).
const PAPER_WHITE: f64 = 0.97;

fn rect(r: &DrawRecord) -> Rect {
    Rect::placed(Affine::from_array(r.ctm))
}

/// Size tolerance of a draw: a machine pixel on axis-aligned and quarter-turn draws.
fn size_tol(o: &DrawRecord) -> f64 {
    let (rot, _, _) = scan::rotation_of(Affine::from_array(o.ctm));
    let rem = rot.rem_euclid(90.0);
    let min_res = o.page_res.0.min(o.page_res.1);
    if (rem < 0.01 || rem > 89.99) && min_res > 0.0 && min_res.is_finite() {
        72.0 / min_res + 0.15
    } else {
        ROTATED_SIZE_TOL_PT
    }
}

/// Same place on the page.
fn same_box(o: &DrawRecord, n: &DrawRecord) -> bool {
    let (ro, rn) = (rect(o), rect(n));
    let (cxo, cyo) = ((ro.min_x + ro.max_x) * 0.5, (ro.min_y + ro.max_y) * 0.5);
    let (cxn, cyn) = ((rn.min_x + rn.max_x) * 0.5, (rn.min_y + rn.max_y) * 0.5);
    let tol = size_tol(o);
    (cxo - cxn).abs() <= CENTRE_TOL_PT && (cyo - cyn).abs() <= CENTRE_TOL_PT && (ro.width() - rn.width()).abs() <= tol && (ro.height() - rn.height()).abs() <= tol
}

/// The original image is at the printer dpi already (no resample due), by the scan's own rule
/// (3 decimals, 0.01 dpi): an image at 1200.099 dpi is resampled to 1200, keeping its pixel
/// count but not its samples.
fn at_printer_res(o: &DrawRecord) -> bool {
    let m = Affine::from_array(o.ctm);
    let (sx, sy) = (m.scaling_x().abs(), m.scaling_y().abs());
    if sx <= 0.0 || sy <= 0.0 || o.width == 0 || o.height == 0 {
        return true;
    }
    let (rx, ry) = (scan::round3(f64::from(o.width) * 72.0 / sx), scan::round3(f64::from(o.height) * 72.0 / sy));
    let (px, py) = o.page_res;
    let near = |a: f64, b: f64| (a - b).abs() <= scan::RESOLUTION_EPS;
    (near(rx, px) && near(ry, py)) || (near(rx, py) && near(ry, px))
}

/// A resampled draw: axis-aligned, at the printer dpi on both page axes.
fn check_resampled(o: &DrawRecord, n: &DrawRecord) -> Result<(), String> {
    let m = Affine::from_array(n.ctm);
    let scale = m.a.abs().max(m.d.abs()).max(1e-9);
    if m.b.abs() > scale * 1e-6 || m.c.abs() > scale * 1e-6 {
        return Err(format!("resampled image /{} is drawn at an angle ({:?})", n.name, n.ctm));
    }
    let (rx, ry) = (f64::from(n.width) * 72.0 / m.a.abs().max(1e-9), f64::from(n.height) * 72.0 / m.d.abs().max(1e-9));
    let (px, py) = o.page_res;
    if (rx - px).abs() > px * RES_REL_TOL || (ry - py).abs() > py * RES_REL_TOL {
        return Err(format!(
            "resampled image /{} is at {rx:.1}×{ry:.1} dpi, the printer needs {px:.1}×{py:.1} dpi ({}×{} px)",
            n.name, n.width, n.height
        ));
    }
    Ok(())
}

/// Lightness (0 black … 1 white) of a colour given by component values in a colour family.
fn lightness(family: &str, v: &[f64]) -> Option<f64> {
    let c = |i: usize| v.get(i).copied().unwrap_or(0.0).clamp(0.0, 1.0);
    if family.starts_with("Separation") || family == "DeviceN" {
        // tints are amounts of ink
        return Some(1.0 - v.iter().fold(0.0f64, |a, &x| a.max(x.clamp(0.0, 1.0))));
    }
    match (family, v.len()) {
        ("DeviceGray" | "CalGray" | "ICCBased", 1) => Some(c(0)),
        ("DeviceRGB" | "CalRGB" | "ICCBased", 3) => Some(0.299 * c(0) + 0.587 * c(1) + 0.114 * c(2)),
        ("DeviceCMYK" | "ICCBased", 4) => {
            let k = 1.0 - c(3);
            Some(0.299 * (1.0 - c(0)) * k + 0.587 * (1.0 - c(1)) * k + 0.114 * (1.0 - c(2)) * k)
        }
        _ => None,
    }
}

/// Lightness of sample value `s` (0 or 1) of a 1-bit image, from its colour space and /Decode.
fn sample_lightness(cs: &ColorSpaceInfo, decode: Option<&Vec<f64>>, s: u8) -> Option<f64> {
    let n = if cs.indexed.is_some() { 1 } else { usize::from(cs.components.max(1)) };
    let vals: Vec<f64> = (0..n)
        .map(|k| {
            let (d0, d1) = match decode {
                Some(d) if d.len() >= 2 * (k + 1) => (d[2 * k], d[2 * k + 1]),
                _ => (0.0, 1.0),
            };
            d0 + f64::from(s) * (d1 - d0)
        })
        .collect();
    match &cs.indexed {
        Some((base, bn, hival, lookup)) => {
            let bn = usize::from(*bn).max(1);
            let idx = (vals[0].round().max(0.0) as i64).min(*hival).max(0) as usize;
            let entry = lookup.get(idx * bn..idx * bn + bn)?;
            let ev: Vec<f64> = entry.iter().map(|&b| f64::from(b) / 255.0).collect();
            lightness(base.split(':').next().unwrap_or(base), &ev)
        }
        None => lightness(&cs.name, &vals),
    }
}

/// The value a stencil paints (Decode [0 1]: 0; [1 0]: 1).
fn painted_value(decode: Option<&Vec<f64>>) -> u8 {
    match decode {
        Some(d) if d.len() >= 2 && d[0] > d[1] => 1,
        _ => 0,
    }
}

/// Fill as (space, values): no colour set yet = DeviceGray black.
fn fill_colour(f: &Fill) -> (Space, Vec<f64>) {
    if f.op.is_none() {
        (Space::DeviceGray, vec![0.0])
    } else {
        (f.space, f.values.clone())
    }
}

fn same_colour(a: &Fill, b: &Fill) -> bool {
    let ((sa, va), (sb, vb)) = (fill_colour(a), fill_colour(b));
    sa == sb && va.len() == vb.len() && va.iter().zip(&vb).all(|(x, y)| (x - y).abs() <= COLOUR_EPS)
}

/// Black ink level of an achromatic black-only fill (1.0 = full black), None for colours.
fn fill_black_level(f: &Fill) -> Option<f64> {
    let (space, v) = fill_colour(f);
    match (space, v.len()) {
        (Space::DeviceGray | Space::Gray, 1) => Some(1.0 - v[0]),
        (Space::DeviceCMYK | Space::Cmyk, 4) if v[..3].iter().all(|x| x.abs() <= COLOUR_EPS) => Some(v[3]),
        (Space::DeviceRGB | Space::Rgb, 3) if (v[0] - v[1]).abs() <= COLOUR_EPS && (v[1] - v[2]).abs() <= COLOUR_EPS => Some(1.0 - v[0]),
        (Space::SepBlack | Space::SepBlackStep, 1) => Some(v[0]),
        _ => None,
    }
}

/// The black of a stencil may become exactly what «Inchiostro K» / DeviceGray ask.
fn allowed_black(r: &AuditRules, level: f64) -> bool {
    (level - 1.0).abs() <= COLOUR_EPS || (r.rewrite_black && (level - r.black_level).abs() <= COLOUR_EPS)
}

fn check_stencil_fill(r: &AuditRules, o: &DrawRecord, n: &DrawRecord) -> Result<(), String> {
    if same_colour(&o.fill, &n.fill) {
        return Ok(());
    }
    let what = |f: &Fill| format!("{:?} {:?}", fill_colour(f).0, fill_colour(f).1);
    // only black printed as black may change (its own rule, not the scan's): full black ink,
    // no other colorant
    if fill_black_level(&o.fill).is_none_or(|l| l < 1.0 - COLOUR_EPS) {
        return Err(format!("the colour of stencil /{} changed ({} → {}): only black may change", n.name, what(&o.fill), what(&n.fill)));
    }
    let Some(level) = fill_black_level(&n.fill) else {
        return Err(format!("the black of stencil /{} became a colour ({})", n.name, what(&n.fill)));
    };
    let space_ok = fill_colour(&n.fill).0 == fill_colour(&o.fill).0 || (r.device_gray && fill_colour(&n.fill).0 == Space::DeviceGray);
    if !(r.rewrite_black || r.device_gray) || !space_ok || !allowed_black(r, level) {
        return Err(format!("the black of stencil /{} changed without a setting asking for it ({} → {})", n.name, what(&o.fill), what(&n.fill)));
    }
    Ok(())
}

/// Colour space of a non-stencil image: kept, or DeviceGray when asked (never for spot colours).
fn check_colour_space(r: &AuditRules, o: &DrawRecord, n: &DrawRecord) -> Result<(), String> {
    let (Some(co), Some(cn)) = (&o.cs, &n.cs) else {
        return if o.cs.is_none() && n.cs.is_none() { Ok(()) } else { Err(format!("the colour space of /{} cannot be read any more", n.name)) };
    };
    if co.name == cn.name && co.components == cn.components {
        return check_palette(r, n, co, cn);
    }
    // spot colours and DeviceN never become gray; a `Black` separation is the process black
    // (the K plate, where DeviceGray prints too)
    let spot = |c: &ColorSpaceInfo| {
        c.name == "Separation" || c.name == "DeviceN" || c.indexed.as_ref().is_some_and(|(b, ..)| b == "Separation" || b == "DeviceN")
    };
    if r.device_gray && cn.name == "DeviceGray" && !spot(co) {
        // a 1-bit palette: its lighter colour becomes paper, so it must have been paper white
        if co.indexed.is_some() && o.bits == 1 {
            let l = |s| sample_lightness(co, o.decode.as_ref(), s);
            if let (Some(l0), Some(l1)) = (l(0), l(1)) {
                if l0.max(l1) < PAPER_WHITE {
                    return Err(format!("a coloured palette entry of /{} became paper white (DeviceGray), lightness {:.2}", n.name, l0.max(l1)));
                }
            }
        }
        return Ok(());
    }
    Err(format!("the colour space of /{} changed ({} → {})", n.name, co.name, cn.name))
}

/// Indexed palettes: only entries that were pure black may take the K value.
fn check_palette(r: &AuditRules, n: &DrawRecord, co: &ColorSpaceInfo, cn: &ColorSpaceInfo) -> Result<(), String> {
    let (Some((bo, no, ho, lo)), Some((bn, nn, hn, ln))) = (&co.indexed, &cn.indexed) else {
        return Ok(());
    };
    if bo != bn || no != nn || ho != hn || lo.len() != ln.len() {
        return Err(format!("the palette of /{} changed shape", n.name));
    }
    if lo == ln {
        return Ok(());
    }
    let bnum = usize::from(*no).max(1);
    let family = bo.split(':').next().unwrap_or(bo);
    for (eo, en) in lo.chunks(bnum).zip(ln.chunks(bnum)) {
        if eo == en {
            continue;
        }
        let f = |e: &[u8]| e.iter().map(|&b| f64::from(b) / 255.0).collect::<Vec<_>>();
        let was_black = if bo.starts_with("Separation") { eo.iter().all(|&b| b == 255) } else { lightness(family, &f(eo)).is_some_and(|l| l <= 0.001) };
        if !r.rewrite_black || !was_black {
            return Err(format!("the palette of /{} changed on a colour that is not pure black", n.name));
        }
    }
    Ok(())
}

/// The sample value that prints darker is the same in both draws, and the two values differ.
fn check_polarity(o: &DrawRecord, n: &DrawRecord) -> Result<(), String> {
    if o.stencil && n.stencil {
        if painted_value(o.decode.as_ref()) != painted_value(n.decode.as_ref()) {
            return Err(format!("stencil /{} paints the opposite pixels (/Decode {:?} → {:?})", n.name, o.decode, n.decode));
        }
        return Ok(());
    }
    if o.stencil || n.stencil {
        return Ok(());
    }
    let (Some(co), Some(cn)) = (&o.cs, &n.cs) else { return Ok(()) };
    if bits_per_pixel(o) != Some(1) || bits_per_pixel(n) != Some(1) {
        // several components: a sample value is not a colour (left to the conformance check)
        if o.bits > 1 && n.bits > 1 {
            return check_gray_direction(o, n);
        }
        return Ok(());
    }
    if o.bits == 1 && n.bits == 1 {
        let lo = (sample_lightness(co, o.decode.as_ref(), 0), sample_lightness(co, o.decode.as_ref(), 1));
        let ln = (sample_lightness(cn, n.decode.as_ref(), 0), sample_lightness(cn, n.decode.as_ref(), 1));
        if let ((Some(o0), Some(o1)), (Some(n0), Some(n1))) = (lo, ln) {
            if (o0 - o1).abs() >= MIN_CONTRAST {
                if (n0 - n1).abs() < MIN_CONTRAST {
                    return Err(format!("image /{} became uniform: both sample values print the same", n.name));
                }
                if (o0 < o1) != (n0 < n1) {
                    return Err(format!("image /{} is inverted: the sample value that printed dark now prints light", n.name));
                }
            }
        }
    }
    Ok(())
}

/// Multi-bit images: the first /Decode pair keeps its direction and range.
fn check_gray_direction(o: &DrawRecord, n: &DrawRecord) -> Result<(), String> {
    if o.cs.as_ref().map(|c| c.components) != Some(1) || n.cs.as_ref().map(|c| c.components) != Some(1) {
        return Ok(());
    }
    let dir = |d: Option<&Vec<f64>>| d.filter(|d| d.len() >= 2).map_or(1.0, |d| d[1] - d[0]);
    let (d_o, d_n) = (dir(o.decode.as_ref()), dir(n.decode.as_ref()));
    if d_o.abs() >= MIN_CONTRAST && (d_n.abs() < MIN_CONTRAST || d_o.signum() != d_n.signum()) {
        return Err(format!("image /{} is inverted or flattened (/Decode {:?} → {:?})", n.name, o.decode, n.decode));
    }
    Ok(())
}

/// Bits of one pixel as the file declares it (None when the colour space is unreadable).
fn bits_per_pixel(r: &DrawRecord) -> Option<u32> {
    if r.stencil {
        return Some(1);
    }
    let comps = r.cs.as_ref().map(|c| if c.indexed.is_some() { 1 } else { u32::from(c.components.max(1)) })?;
    Some(u32::from(r.bits) * comps)
}

/// Same pixel count but other samples: only when a setting rewrites pixels.
fn samples_may_change(r: &AuditRules, o: &DrawRecord, split: bool) -> bool {
    split
        || (r.lighten_solid_blacks && (o.bits == 1 || o.stencil))
        || (r.enable_resize && (o.bits == 1 || o.stencil) && !at_printer_res(o))
        || (r.device_gray && o.bits > 1 && !o.stencil && o.cs.as_ref().is_some_and(|c| c.name == "CalGray" || (c.name == "ICCBased" && c.components == 1)))
}

/// One original draw against one saved draw at the same place.
fn check_pair(r: &AuditRules, o: &DrawRecord, n: &DrawRecord, split: bool, stats: &mut AuditStats) -> Result<(), String> {
    if o.in_pattern != n.in_pattern {
        return Err(format!("image /{} moved in or out of a tiling pattern", n.name));
    }
    if o.fill.overprint != n.fill.overprint {
        return Err(format!("overprint of image /{} changed ({} → {})", n.name, o.fill.overprint, n.fill.overprint));
    }
    if o.color_key != n.color_key || o.mask.is_some() != n.mask.is_some() {
        return Err(format!("the transparency mask of image /{} was lost or added", n.name));
    }
    if let (Some((ow, oh)), Some(nm)) = (o.mask, n.mask) {
        // a mask as large as its image (white transparent) follows the new pixels
        if (ow, oh) == (o.width, o.height) && nm != (n.width, n.height) {
            return Err(format!("the transparency mask of image /{} is {}×{} px, the image {}×{} px", n.name, nm.0, nm.1, n.width, n.height));
        }
    }
    if o.stencil != n.stencil && !split {
        return Err(format!("image /{} changed kind (stencil {} → {})", n.name, o.stencil, n.stencil));
    }
    if (o.bits == 1) != (n.bits == 1) && !split {
        return Err(format!("image /{} changed depth ({} → {} bit)", n.name, o.bits, n.bits));
    }
    if (o.width, o.height) != (n.width, n.height) {
        let resample_ok = r.enable_resize && (o.bits == 1 || o.stencil || (split && n.stencil));
        if !resample_ok {
            return Err(format!("image /{} changed size ({}×{} → {}×{} px) without being resampled", n.name, o.width, o.height, n.width, n.height));
        }
        check_resampled(o, n)?;
        stats.resampled += 1;
    } else if o.samples == n.samples && bits_per_pixel(o).is_some() && bits_per_pixel(o) != bits_per_pixel(n) {
        return Err(format!(
            "image /{} keeps its stored samples but now declares {} bit(s) per pixel instead of {}: the pixels would be misread",
            n.name,
            bits_per_pixel(n).unwrap_or(0),
            bits_per_pixel(o).unwrap_or(0)
        ));
    } else if o.samples != n.samples && !samples_may_change(r, o, split) {
        return Err(format!("image /{} has other pixels than the original although nothing asked to change them (wrong image drawn?)", n.name));
    }
    if n.stencil {
        if o.stencil {
            check_stencil_fill(r, o, n)?;
        } else {
            // grayscale split: the mask paints the black at full strength or at the K value
            let Some(level) = fill_black_level(&n.fill) else {
                return Err(format!("the line-art mask /{} is painted in a colour", n.name));
            };
            if !allowed_black(r, level) {
                return Err(format!("the line-art mask /{} is painted at {:.0} % black", n.name, level * 100.0));
            }
        }
    } else {
        check_colour_space(r, o, n)?;
    }
    check_polarity(o, n)
}

/// The original draw may be missing from the saved file.
fn removable(r: &AuditRules, o: &DrawRecord) -> bool {
    r.remove_outside_trim && !o.in_pattern && scan::outside_trim_box(o.trim.as_ref(), &rect(o))
}

fn audit_page(r: &AuditRules, page: u32, orig: &[&DrawRecord], out: &[&DrawRecord], stats: &mut AuditStats) -> Result<(), AuditFailure> {
    let fail = |detail: String| AuditFailure { page, detail };
    let mut j = 0usize;
    for (i, o) in orig.iter().enumerate() {
        let gray_split_possible = r.grayscale && !o.stencil && o.bits > 1;
        // the saved draws at the place of `o`: one, or a residue and a mask for a grayscale split
        let mut k = 0usize;
        while j + k < out.len() && k < if gray_split_possible { 2 } else { 1 } && same_box(o, out[j + k]) {
            k += 1;
        }
        match k {
            0 => {
                if removable(r, o) {
                    stats.removed += 1;
                    continue;
                }
                let next = out.get(j).map_or("nothing".to_string(), |n| format!("/{} at {:?}", n.name, rect(n)));
                return Err(fail(format!("image draw #{} /{} at {:?} is missing or moved in the saved PDF (found {next})", i + 1, o.name, rect(o))));
            }
            1 => {
                let n = out[j];
                let split = gray_split_possible && n.stencil;
                check_pair(r, o, n, split, stats).map_err(fail)?;
                stats.split += usize::from(split);
            }
            _ => {
                let (a, b) = (out[j], out[j + 1]);
                let (residue, mask) = match (a.stencil, b.stencil) {
                    (false, true) => (a, b),
                    (true, false) => (b, a),
                    _ => {
                        // two images at the same place, not a split: only the first belongs to `o`
                        check_pair(r, o, a, false, stats).map_err(fail)?;
                        j += 1;
                        continue;
                    }
                };
                check_pair(r, o, residue, true, stats).map_err(fail)?;
                check_pair(r, o, mask, true, stats).map_err(fail)?;
                stats.split += 1;
            }
        }
        j += k;
    }
    if let Some(n) = out.get(j) {
        return Err(fail(format!("the saved PDF draws an image that is not in the original: /{} at {:?}", n.name, rect(n))));
    }
    Ok(())
}

/// Compares the image draws of the original (`orig`) with those read back from the saved file.
pub fn audit_draws(r: &AuditRules, orig: &[DrawRecord], out: &[DrawRecord], pages: u32) -> Result<AuditStats, AuditFailure> {
    let mut by_page: BTreeMap<u32, (Vec<&DrawRecord>, Vec<&DrawRecord>)> = BTreeMap::new();
    for d in orig {
        by_page.entry(d.page).or_default().0.push(d);
    }
    for d in out {
        if d.page == 0 || d.page > pages {
            return Err(AuditFailure { page: d.page, detail: "image draw on a page that does not exist".into() });
        }
        by_page.entry(d.page).or_default().1.push(d);
    }
    let mut stats = AuditStats { draws_original: orig.len(), draws_saved: out.len(), ..Default::default() };
    for (page, (o, n)) in &by_page {
        audit_page(r, *page, o, n, &mut stats)?;
    }
    Ok(stats)
}

/// Loads the saved file and audits it against the original draws.
pub fn audit_saved_file(
    path: &std::path::Path,
    orig: &[DrawRecord],
    orig_unreadable: &[u32],
    pages: u32,
    rules: &AuditRules,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<AuditStats, AuditError> {
    let doc = scan::load(path).map_err(|e| AuditError::Unreadable(e.to_string()))?;
    let n_pages = doc.get_pages().len() as u32;
    if n_pages != pages {
        return Err(AuditError::Failed(AuditFailure { page: 0, detail: format!("the saved PDF has {n_pages} pages, the original {pages}") }));
    }
    // only the walk is needed: no decisions that would read pixels
    let opts = scan::ScanOptions {
        res_x: 1200.0,
        res_y: 1200.0,
        enable_resize: false,
        remove_outside_trim: false,
        grayscale: false,
        lighten_solid_blacks: false,
        rewrite_black: false,
        device_gray: false,
        jbig2: false,
    };
    let saved = scan::scan_cancellable(&doc, &opts, cancel, |_, _| {}).map_err(|e| match e {
        scan::ScanError::Cancelled => AuditError::Cancelled,
        other => AuditError::Unreadable(other.to_string()),
    })?;
    drop(doc);
    // pages whose content could not be read are left as they were: the same ones, no more
    if saved.unreadable_pages != orig_unreadable {
        let page = saved.unreadable_pages.iter().chain(orig_unreadable).find(|p| saved.unreadable_pages.contains(p) != orig_unreadable.contains(p)).copied().unwrap_or(0);
        return Err(AuditError::Failed(AuditFailure { page, detail: format!("pages whose content cannot be read changed: {:?} in the original, {:?} in the saved PDF", orig_unreadable, saved.unreadable_pages) }));
    }
    audit_draws(rules, orig, &saved.draws, pages).map_err(AuditError::Failed)
}

#[derive(Debug)]
pub enum AuditError {
    Cancelled,
    /// The saved file cannot be read back (lopdf or the content parser refuses it).
    Unreadable(String),
    Failed(AuditFailure),
}

#[cfg(test)]
#[allow(clippy::cloned_ref_to_slice_refs)]
mod tests {
    use super::*;

    fn rules() -> AuditRules {
        AuditRules {
            enable_resize: true,
            remove_outside_trim: true,
            grayscale: false,
            lighten_solid_blacks: false,
            rewrite_black: false,
            black_level: 1.0,
            device_gray: false,
        }
    }

    fn gray1() -> Option<ColorSpaceInfo> {
        Some(ColorSpaceInfo { name: "DeviceGray".into(), components: 1, indexed: None })
    }

    /// 600 dpi 1-bit DeviceGray image, 2 × 1 inch at (100, 100), on a 1200 dpi page.
    fn draw() -> DrawRecord {
        DrawRecord {
            page: 1,
            name: "Im0".into(),
            ctm: [144.0, 0.0, 0.0, 72.0, 100.0, 100.0],
            width: 1200,
            height: 600,
            stencil: false,
            bits: 1,
            cs: gray1(),
            decode: None,
            fill: Fill::default(),
            in_pattern: false,
            samples: 1,
            page_res: (1200.0, 1200.0),
            trim: Some(Rect::from_corners(0.0, 0.0, 500.0, 700.0)),
            mask: None,
            color_key: false,
        }
    }

    fn resampled() -> DrawRecord {
        DrawRecord { name: "Im0_1".into(), width: 2400, height: 1200, samples: 2, ..draw() }
    }

    fn check(o: Vec<DrawRecord>, n: Vec<DrawRecord>) -> Result<AuditStats, AuditFailure> {
        audit_draws(&rules(), &o, &n, 1)
    }

    #[test]
    fn only_a_pure_black_stencil_fill_may_change() {
        use crate::pdf::color::Space;
        let mut r = rules();
        r.device_gray = true;
        let stencil = |space: Space, values: Vec<f64>| DrawRecord { stencil: true, cs: None, fill: Fill { space, values, op: Some("k".into()), ..Fill::default() }, ..draw() };
        let to_gray = DrawRecord { stencil: true, cs: None, fill: Fill { space: Space::DeviceGray, values: vec![0.0], op: Some("g".into()), ..Fill::default() }, ..resampled() };
        audit_draws(&r, &[stencil(Space::DeviceCMYK, vec![0.0, 0.0, 0.0, 1.0])], &[to_gray.clone()], 1).unwrap();
        // a tint of black (K 90 %) and a rich black must keep their colour
        for v in [vec![0.0, 0.0, 0.0, 0.9], vec![0.6, 0.4, 0.4, 1.0]] {
            let e = audit_draws(&r, &[stencil(Space::DeviceCMYK, v.clone())], &[to_gray.clone()], 1).unwrap_err();
            assert!(e.detail.contains("only black may change"), "{v:?}: {}", e.detail);
        }
    }

    #[test]
    fn coloured_palette_to_device_gray_fails() {
        let mut r = rules();
        r.device_gray = true;
        let palette = |lookup: Vec<u8>| Some(ColorSpaceInfo { name: "Indexed".into(), components: 1, indexed: Some(("DeviceRGB".into(), 3, 1, lookup)) });
        let gray = DrawRecord { decode: Some(vec![1.0, 0.0]), ..resampled() };
        // [white, black] → DeviceGray: fine
        let o = DrawRecord { cs: palette(vec![255, 255, 255, 0, 0, 0]), ..draw() };
        audit_draws(&r, &[o], &[gray.clone()], 1).unwrap();
        // [yellow, black] → DeviceGray: the yellow would print as paper
        let o = DrawRecord { cs: palette(vec![255, 230, 0, 0, 0, 0]), ..draw() };
        let e = audit_draws(&r, &[o], &[gray], 1).unwrap_err();
        assert!(e.detail.contains("palette entry"), "{}", e.detail);
    }

    #[test]
    fn faithful_resample_passes() {
        let s = check(vec![draw()], vec![resampled()]).unwrap();
        assert_eq!((s.resampled, s.removed), (1, 0));
    }

    #[test]
    fn swapped_axes_fail_on_resolution() {
        // right box, but 1200×2400 px squeezed into it: 600 × 2400 dpi
        let n = DrawRecord { width: 1200, height: 2400, ..resampled() };
        let e = check(vec![draw()], vec![n]).unwrap_err();
        assert!(e.detail.contains("dpi"), "{}", e.detail);
    }

    #[test]
    fn moved_draw_fails() {
        let mut n = resampled();
        n.ctm[4] += 0.5;
        let e = check(vec![draw()], vec![n]).unwrap_err();
        assert!(e.detail.contains("missing or moved"), "{}", e.detail);
    }

    #[test]
    fn removal_only_outside_the_trim_box() {
        let mut bleed = draw();
        bleed.ctm = [144.0, 0.0, 0.0, 72.0, 520.0, 100.0]; // right of the 500 pt trim box
        let s = check(vec![bleed.clone(), draw()], vec![resampled()]).unwrap();
        assert_eq!(s.removed, 1);
        let e = check(vec![draw(), bleed.clone()], vec![DrawRecord { ctm: bleed.ctm, ..resampled() }]).unwrap_err();
        assert!(e.detail.contains("#1"), "an image inside the trim box disappeared: {}", e.detail);
    }

    #[test]
    fn extra_draw_fails() {
        let e = check(vec![draw()], vec![resampled(), resampled()]).unwrap_err();
        assert!(e.detail.contains("not in the original"), "{}", e.detail);
    }

    #[test]
    fn other_pixels_at_the_same_size_fail() {
        // already at the printer dpi: nothing may change its samples
        let o = DrawRecord { width: 2400, height: 1200, ..draw() };
        let n = DrawRecord { samples: 99, ..o.clone() };
        let e = check(vec![o.clone()], vec![n.clone()]).unwrap_err();
        assert!(e.detail.contains("other pixels"), "{}", e.detail);
        // holes in the solid blacks do change them
        let r = AuditRules { lighten_solid_blacks: true, ..rules() };
        assert!(audit_draws(&r, &[o], &[n], 1).is_ok());
    }

    #[test]
    fn inverted_decode_fails() {
        let n = DrawRecord { decode: Some(vec![1.0, 0.0]), ..resampled() };
        let e = check(vec![draw()], vec![n]).unwrap_err();
        assert!(e.detail.contains("inverted"), "{}", e.detail);
        // DeviceGray with the K value keeps the dark value dark
        let r = AuditRules { device_gray: true, rewrite_black: true, black_level: 0.85, ..rules() };
        let n = DrawRecord { decode: Some(vec![0.15, 1.0]), ..resampled() };
        assert!(audit_draws(&r, &[draw()], &[n], 1).is_ok());
        let flat = DrawRecord { decode: Some(vec![1.0, 1.0]), ..resampled() };
        assert!(audit_draws(&r, &[draw()], &[flat], 1).unwrap_err().detail.contains("uniform"));
    }

    #[test]
    fn spot_colour_never_becomes_device_gray() {
        let spot = Some(ColorSpaceInfo { name: "Separation".into(), components: 1, indexed: None });
        let o = DrawRecord { cs: spot, ..draw() };
        let r = AuditRules { device_gray: true, ..rules() };
        let e = audit_draws(&r, &[o], &[resampled()], 1).unwrap_err();
        assert!(e.detail.contains("colour space"), "{}", e.detail);
        // a CMYK bitmap may, when asked
        let cmyk = DrawRecord { cs: Some(ColorSpaceInfo { name: "DeviceCMYK".into(), components: 4, indexed: None }), decode: Some(vec![0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0]), ..draw() };
        let n = DrawRecord { decode: Some(vec![1.0, 0.0]), ..resampled() };
        assert!(audit_draws(&r, &[cmyk.clone()], &[n], 1).is_ok(), "CMYK sample 0 = full K → DeviceGray sample 0 = black");
        assert!(audit_draws(&rules(), &[cmyk], &[resampled()], 1).is_err(), "not without the setting");
        // a palette over the Black separation (process K) may: real book HOMUNCULUS 8 p. 7
        let sep_black = DrawRecord { cs: Some(ColorSpaceInfo { name: "Indexed".into(), components: 1, indexed: Some(("Separation:Black".into(), 1, 1, vec![0, 255])) }), ..draw() };
        let n = DrawRecord { decode: Some(vec![1.0, 0.0]), ..resampled() };
        assert!(audit_draws(&r, &[sep_black], &[n], 1).is_ok());
        // over a real spot colour it may not
        let spot_pal = DrawRecord { cs: Some(ColorSpaceInfo { name: "Indexed".into(), components: 1, indexed: Some(("Separation".into(), 1, 1, vec![0, 255])) }), ..draw() };
        assert!(audit_draws(&r, &[spot_pal], &[DrawRecord { decode: Some(vec![1.0, 0.0]), ..resampled() }], 1).is_err());
    }

    fn stencil(fill: Fill) -> DrawRecord {
        DrawRecord { stencil: true, cs: None, fill, ..draw() }
    }

    fn fill(space: Space, op: &str, values: &[f64]) -> Fill {
        Fill { space, op: Some(op.into()), values: values.to_vec(), overprint: false }
    }

    #[test]
    fn stencil_colour_and_black_rules() {
        let red = fill(Space::DeviceRGB, "rg", &[1.0, 0.0, 0.0]);
        let k100 = fill(Space::DeviceCMYK, "k", &[0.0, 0.0, 0.0, 1.0]);
        let k85 = fill(Space::DeviceCMYK, "k", &[0.0, 0.0, 0.0, 0.85]);
        let new = |f: Fill| DrawRecord { width: 2400, height: 1200, samples: 2, ..stencil(f) };
        let r_k = AuditRules { rewrite_black: true, black_level: 0.85, ..rules() };
        // a coloured mask printed black
        let e = audit_draws(&r_k, &[stencil(red.clone())], &[new(Fill::default())], 1).unwrap_err();
        assert!(e.detail.contains("colour of stencil"), "{}", e.detail);
        // K value as asked
        assert!(audit_draws(&r_k, &[stencil(k100.clone())], &[new(k85.clone())], 1).is_ok());
        // not without the setting, nor at another value
        assert!(audit_draws(&rules(), &[stencil(k100.clone())], &[new(k85.clone())], 1).is_err());
        let k70 = fill(Space::DeviceCMYK, "k", &[0.0, 0.0, 0.0, 0.70]);
        assert!(audit_draws(&r_k, &[stencil(k100.clone())], &[new(k70)], 1).is_err());
        // overprint lost
        let mut k100_op = k100.clone();
        k100_op.overprint = true;
        let e = audit_draws(&r_k, &[stencil(k100_op)], &[new(k85)], 1).unwrap_err();
        assert!(e.detail.contains("overprint"), "{}", e.detail);
        // stencil polarity
        let flipped = DrawRecord { decode: Some(vec![1.0, 0.0]), ..new(k100.clone()) };
        assert!(audit_draws(&rules(), &[stencil(k100)], &[flipped], 1).unwrap_err().detail.contains("opposite"));
    }

    #[test]
    fn grayscale_split_residue_and_mask() {
        let gray8 = DrawRecord { bits: 8, width: 600, height: 300, ..draw() };
        let residue = DrawRecord { samples: 7, ..gray8.clone() };
        let mask = DrawRecord { stencil: true, bits: 1, cs: None, width: 2400, height: 1200, samples: 8, ..draw() };
        let r = AuditRules { grayscale: true, ..rules() };
        let s = audit_draws(&r, &[gray8.clone()], &[residue.clone(), mask.clone()], 1).unwrap();
        assert_eq!((s.split, s.resampled), (1, 1));
        // without the setting the extra mask is a foreign draw
        assert!(audit_draws(&rules(), &[gray8.clone()], &[residue, mask.clone()], 1).is_err());
        // a mask painted in colour
        let red_mask = DrawRecord { fill: fill(Space::DeviceRGB, "rg", &[1.0, 0.0, 0.0]), ..mask };
        assert!(audit_draws(&r, &[gray8], &[red_mask], 1).unwrap_err().detail.contains("colour"));
    }

    #[test]
    fn indexed_palette_changes_only_on_black() {
        let pal = |lookup: Vec<u8>| Some(ColorSpaceInfo { name: "Indexed".into(), components: 1, indexed: Some(("DeviceRGB".into(), 3, 1, lookup)) });
        let o = DrawRecord { cs: pal(vec![255, 255, 255, 0, 0, 0]), ..draw() };
        let k = DrawRecord { cs: pal(vec![255, 255, 255, 38, 38, 38]), ..resampled() };
        let r_k = AuditRules { rewrite_black: true, black_level: 0.85, ..rules() };
        assert!(audit_draws(&r_k, &[o.clone()], &[k.clone()], 1).is_ok());
        assert!(audit_draws(&rules(), &[o.clone()], &[k], 1).is_err());
        let white_changed = DrawRecord { cs: pal(vec![200, 200, 200, 0, 0, 0]), ..resampled() };
        assert!(audit_draws(&r_k, &[o.clone()], &[white_changed], 1).is_err());
        let swapped = DrawRecord { cs: pal(vec![0, 0, 0, 255, 255, 255]), ..resampled() };
        assert!(audit_draws(&r_k, &[o], &[swapped], 1).is_err());
    }

    #[test]
    fn same_samples_with_another_pixel_layout_fail() {
        // 1-bit CMYK (4 bits per pixel) relabelled DeviceGray 1-bit with the same bytes
        let cmyk = DrawRecord { width: 2400, height: 1200, cs: Some(ColorSpaceInfo { name: "DeviceCMYK".into(), components: 4, indexed: None }), ..draw() };
        let gray = DrawRecord { cs: gray1(), decode: Some(vec![0.15, 1.0]), ..cmyk.clone() };
        let r = AuditRules { device_gray: true, ..rules() };
        let e = audit_draws(&r, &[cmyk], &[gray], 1).unwrap_err();
        assert!(e.detail.contains("bit(s) per pixel"), "{}", e.detail);
    }

    #[test]
    fn resample_keeping_the_pixel_count_may_change_samples() {
        // 1200 × 1200.099 dpi: off by more than 0.01 dpi, resampled to 1200 with the same size
        let o = DrawRecord { width: 1265, height: 1417, ctm: [75.9, 0.0, 0.0, 85.013, 264.781, 430.821], ..draw() };
        let n = DrawRecord { samples: 42, ..o.clone() };
        assert!(audit_draws(&rules(), &[o.clone()], &[n.clone()], 1).is_ok());
        let off = AuditRules { enable_resize: false, ..rules() };
        assert!(audit_draws(&off, &[o], &[n], 1).is_err(), "not with resampling off");
    }

    #[test]
    fn transparency_mask_follows_the_image() {
        let o = DrawRecord { mask: Some((1200, 600)), ..draw() };
        assert!(audit_draws(&rules(), &[o.clone()], &[DrawRecord { mask: Some((2400, 1200)), ..resampled() }], 1).is_ok());
        let e = audit_draws(&rules(), &[o.clone()], &[DrawRecord { mask: Some((1200, 600)), ..resampled() }], 1).unwrap_err();
        assert!(e.detail.contains("mask"), "{}", e.detail);
        let e = audit_draws(&rules(), &[o], &[resampled()], 1).unwrap_err();
        assert!(e.detail.contains("lost"), "{}", e.detail);
    }
}
