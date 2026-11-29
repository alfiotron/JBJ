//! Prepress conformance check (optional, setting `conformanceCheck`, off by default).
//!
//! Before the processed PDF is saved, every page JBJ changed is rendered from the original
//! and from the processed document with `hayro`, an independent pure-Rust rasterizer (not
//! the code that wrote the pages), and compared:
//!
//! 1. **Overlay** — texts, balloons, clipping paths and every non-bitmap graphic.
//!    - 1A: with the touched bitmaps replaced by a fully transparent 1×1 stencil in both
//!      documents, the two renders must be identical byte for byte.
//!    - 1B: on the full renders, a bitmap must never darken white paper (a resampled image
//!      over a white balloon or leaking out of its clip) nor change dark vector artwork
//!      (text covered or moved).
//! 2. **Image** — every resampled image keeps its place and its look:
//!    - 2A: page-space centre and size of the new placement match the original one;
//!    - 2B: on interpolated renders, the image area correlates with the original (NCC, no
//!      polarity inversion, no shift) and the mean ink of each cell stays within the limits
//!      the black settings allow.
//!
//! Any failure blocks the save (fail-fast, like a failed image).

// `ConformanceError::Failed` carries the debug renders by value (public API shared with the
// integration tests); it travels once per job, size does not matter here
#![allow(clippy::result_large_err)]

use crate::pdf::geom::{Affine, Rect};
use crate::pdf::write::{self, Edit, EditKind, OwnerChanges, OwnerRef};
use crate::settings::Settings;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::Pdf;
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// 144 dpi.
pub const RENDER_SCALE: f32 = 2.0;
/// Largest render (pixels) before the scale is lowered for very large pages.
const MAX_RENDER_PIXELS: f64 = 40_000_000.0;
/// NCC search window (pixels at the render scale).
const SHIFT_RANGE: i32 = 6;
/// Samples used by one NCC evaluation on large regions (the region is strided above it).
const NCC_MAX_SAMPLES: usize = 400_000;
/// Radius of the box low-pass applied before the correlation. Screentones and fine line art
/// are at or past the Nyquist limit of a 144 dpi render (85 lpi ≈ 1.7 px): there the two
/// renders only differ by their aliasing, which says nothing about the image. The correlation
/// compares the shapes (≈ 5 px and up) instead; the mean-ink cells use the raw maps.
const NCC_BLUR_RADIUS: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConformanceFailureKind {
    /// Texts, balloons, clipping paths or other non-bitmap graphics changed.
    Overlay,
    /// A resampled image moved, changed size, polarity or look.
    Image,
}

/// 8-bit grayscale buffer (for the debug TIFFs).
#[derive(Clone, Debug, PartialEq)]
pub struct GrayDebugImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct ConformanceFailure {
    pub page: u32,
    pub kind: ConformanceFailureKind,
    pub detail: String,
    /// Original render, processed render, difference (white = equal), when asked for.
    pub debug_images: Option<(GrayDebugImage, GrayDebugImage, GrayDebugImage)>,
}

/// One draw of a replaced image: where it was and where the processed PDF puts it.
#[derive(Clone, Debug, PartialEq)]
pub struct ReplacedImageCheck {
    pub page: u32,
    /// Full CTM of the original draw (unit square → default user space of the page).
    pub orig_ctm: [f64; 6],
    /// Full CTM of the new draw in the processed PDF.
    pub target_ctm: [f64; 6],
    pub rotation: f64,
    pub page_res_x: f64,
    pub page_res_y: f64,
    /// Source dpi / printer dpi (largest axis).
    pub resize_factor: f64,
    /// True when the draw is inside a `TilingPattern` (`PatternType = 1`).
    pub tiled: bool,
}

/// A draw removed on purpose (outside the trim box), in the original document.
#[derive(Clone, Debug, PartialEq)]
pub struct RemovedDraw {
    pub page_id: ObjectId,
    /// Form XObject drawing it (`None` = the page content).
    pub owner_id: Option<ObjectId>,
    pub name_in_owner: String,
    pub occurrence: u32,
}

#[derive(Clone, Debug, Default)]
pub struct ConformancePlan {
    /// 1-based page numbers changed by the job.
    pub modified_pages: Vec<u32>,
    /// Image XObjects of the original document that the job replaced, removed or recoloured.
    pub touched_orig_xobjects: HashSet<ObjectId>,
    /// Image XObjects of the processed document that are new or recoloured (ids of `out_doc`).
    pub touched_out_xobjects: HashSet<ObjectId>,
    pub replaced_images: Vec<ReplacedImageCheck>,
    pub removed_draws: Vec<RemovedDraw>,
}

#[derive(Debug)]
pub enum ConformanceError {
    Cancelled,
    Failed(ConformanceFailure),
    /// The check itself could not run (serialization / rasterizer failure).
    Internal(String),
}

impl std::fmt::Display for ConformanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConformanceError::Cancelled => write!(f, "cancelled"),
            ConformanceError::Failed(x) => write!(f, "page {} {:?}: {}", x.page, x.kind, x.detail),
            ConformanceError::Internal(e) => write!(f, "internal: {e}"),
        }
    }
}

// ───────────────────────────── serialization ─────────────────────────────

/// Serializes a document in memory (classic xref) for `hayro`.
pub fn doc_to_pdf_bytes(doc: &Document) -> Result<Vec<u8>, String> {
    owned_doc_to_pdf_bytes(doc.clone())
}

fn owned_doc_to_pdf_bytes(mut doc: Document) -> Result<Vec<u8>, String> {
    // trailer entries of the source's xref stream / incremental updates point at offsets of
    // the source file: stale in the new one
    for key in [&b"Prev"[..], b"XRefStm", b"W", b"Index", b"Length", b"Filter", b"DecodeParms"] {
        doc.trailer.remove(key);
    }
    if doc.trailer.get(b"Type").ok().and_then(|o| o.as_name().ok()) == Some(b"XRef") {
        doc.trailer.remove(b"Type");
    }
    let mut buf = Vec::new();
    doc.save_to(&mut buf).map_err(|e| format!("serialize: {e}"))?;
    Ok(buf)
}

fn open_pdf(bytes: Vec<u8>) -> Result<Pdf, String> {
    Pdf::new(Arc::new(bytes)).map_err(|e| format!("hayro cannot read the document: {e:?}"))
}

/// A copy of `doc` where the image streams in `ids` are replaced by a transparent 1×1 stencil.
fn without_images(doc: &Document, ids: &HashSet<ObjectId>) -> Document {
    let mut out = Document::with_version(doc.version.clone());
    out.trailer = doc.trailer.clone();
    out.max_id = doc.max_id;
    out.objects = doc
        .objects
        .iter()
        .map(|(id, o)| {
            let obj = if ids.contains(id) && is_image(doc, o) { Object::Stream(transparent_stencil()) } else { o.clone() };
            (*id, obj)
        })
        .collect::<BTreeMap<_, _>>();
    out
}

fn is_image(doc: &Document, o: &Object) -> bool {
    o.as_stream().ok().and_then(|s| s.dict.get(b"Subtype").ok()).map(|t| doc.dereference(t).map(|(_, x)| x).unwrap_or(t)).and_then(|t| t.as_name().ok())
        == Some(b"Image")
}

/// `<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /ImageMask true /Decode [0 1] >>`
/// with its only sample at 1: masked out, nothing is painted.
fn transparent_stencil() -> Stream {
    Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 1,
            "Height" => 1,
            "ImageMask" => true,
            "Decode" => vec![Object::Integer(0), Object::Integer(1)],
        },
        vec![0x80],
    )
}

/// Drops content streams, annotations and unshared page resources from pages that are not
/// verified, keeping the page tree structure and inheritable boxes intact to cut memory usage.
fn strip_unverified_pages(doc: &mut Document, keep_pages: &HashSet<u32>) {
    let pages = doc.get_pages();
    if pages.len() <= keep_pages.len() {
        return;
    }
    let drop_ids: Vec<ObjectId> = pages.into_iter().filter(|(num, _)| !keep_pages.contains(num)).map(|(_, id)| id).collect();
    if drop_ids.is_empty() {
        return;
    }
    for page_id in drop_ids {
        if let Ok(dict) = doc.get_dictionary_mut(page_id) {
            for key in [&b"Contents"[..], b"Annots", b"Thumb", b"PieceInfo"] {
                dict.remove(key);
            }
            // Replace with a fresh inline empty dict so shared indirect /Resources stay untouched.
            dict.set("Resources", Object::Dictionary(lopdf::Dictionary::new()));
        }
    }
    doc.prune_objects();
}

/// The original with the intentional removals (bleed strips) already applied.
fn expected_original(mut doc: Document, removed: &[RemovedDraw]) -> Result<Document, String> {
    let mut by_owner: Vec<(OwnerRef, ObjectId, Vec<Edit>)> = Vec::new();
    let mut seen: HashSet<(OwnerRef, String, u32)> = HashSet::new();
    for r in removed {
        let owner = match r.owner_id {
            Some(f) => OwnerRef::Form(f),
            None => OwnerRef::Page(r.page_id),
        };
        if !seen.insert((owner, r.name_in_owner.clone(), r.occurrence)) {
            continue;
        }
        let edit = Edit { name: r.name_in_owner.clone(), occurrence: r.occurrence, kind: EditKind::Remove };
        match by_owner.iter_mut().find(|(o, _, _)| *o == owner) {
            Some((_, _, edits)) => edits.push(edit),
            None => by_owner.push((owner, r.page_id, vec![edit])),
        }
    }
    let mut cache = write::DrawCache::default();
    for (owner, page_id, edits) in by_owner {
        let fallback_resources = match owner {
            OwnerRef::Form(_) => doc
                .get_page_resources(page_id)
                .ok()
                .and_then(|(d, ids)| d.cloned().or_else(|| ids.first().and_then(|id| doc.get_dictionary(*id).ok()).cloned())),
            OwnerRef::Page(_) => None,
        };
        let ch = OwnerChanges {
            owner,
            new_xobjects: vec![],
            new_xobject_refs: vec![],
            new_pattern_refs: vec![],
            edits,
            fallback_resources,
            initial_fill: Default::default(),
        };
        write::apply_owner_stats(&mut doc, ch, &mut cache).map_err(|e| format!("expected original {owner:?}: {e}"))?;
    }
    Ok(doc)
}

// ───────────────────────────── rendering ─────────────────────────────

struct Raster {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
    /// PDF default user space → pixel (hayro's own page transform × scale).
    to_px: [f64; 6],
}

impl Raster {
    fn luma(&self) -> Vec<u8> {
        self.rgba.as_chunks::<4>().0.iter().map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114 + 500) / 1000) as u8).collect()
    }
}

fn page_scale(page: &Page<'_>) -> f32 {
    let (w, h) = page.render_dimensions();
    let (w, h) = (f64::from(w.max(1.0)), f64::from(h.max(1.0)));
    let s = f64::from(RENDER_SCALE);
    let mut scale = s;
    if w * h * s * s > MAX_RENDER_PIXELS {
        scale = (MAX_RENDER_PIXELS / (w * h)).sqrt();
    }
    // hayro's pixmaps are at most u16 wide / high
    scale = scale.min(60_000.0 / w).min(60_000.0 / h);
    scale as f32
}

fn render_page(pdf: &Pdf, page_num: u32, scale: Option<f32>) -> Result<Raster, String> {
    let pages = pdf.pages();
    let page = pages.get(page_num as usize - 1).ok_or_else(|| format!("page {page_num} missing in the render"))?;
    let scale = scale.unwrap_or_else(|| page_scale(page));
    let cache = RenderCache::new();
    let pix = hayro::render(
        page,
        &cache,
        &InterpreterSettings::default(),
        &RenderSettings { force_image_interpolation: true, ..Default::default() },
        &PixmapSettings { x_scale: scale, y_scale: scale, bg_color: hayro::vello_cpu::color::palette::css::WHITE },
    );
    let t = hayro::kurbo::Affine::scale(f64::from(scale)) * page.initial_transform(true).to_kurbo();
    Ok(Raster { w: pix.width() as usize, h: pix.height() as usize, rgba: pix.data_as_u8_slice().to_vec(), to_px: t.as_coeffs() })
}

fn map_point(t: &[f64; 6], x: f64, y: f64) -> (f64, f64) {
    (t[0] * x + t[2] * y + t[4], t[1] * x + t[3] * y + t[5])
}

/// Pixel bounding box of a page-space rectangle (fractional pixels).
fn rect_to_px(t: &[f64; 6], r: &Rect) -> (f64, f64, f64, f64) {
    let pts = [map_point(t, r.min_x, r.min_y), map_point(t, r.max_x, r.min_y), map_point(t, r.min_x, r.max_y), map_point(t, r.max_x, r.max_y)];
    let x0 = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let x1 = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let y0 = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let y1 = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    (x0, y0, x1, y1)
}

// ───────────────────────────── calibration ─────────────────────────────

/// Ink ratios of the colour changes JBJ may make, measured on `hayro` itself (DeviceCMYK goes
/// through an ICC profile: 100 % K is not RGB black, so DeviceGray 0 is darker than 100 K).
#[derive(Clone, Copy, Debug)]
struct InkRange {
    lo: f32,
    hi: f32,
}

fn ink_range(settings: &Settings) -> InkRange {
    let k = f64::from(settings.mask_black_level.clamp(0.0, 1.0));
    let inks = calibrate(k).unwrap_or([1.0, k as f32, 1.0, k as f32]);
    let [k100, k_lvl, g0, g_lvl] = inks.map(|v| v.max(1e-3));
    let mut ratios = vec![1.0f32];
    if settings.rewrite_black {
        ratios.push(k_lvl / k100); // CMYK stencil / indexed at K
        ratios.push(g_lvl / g0); // gray image at 1 − K
    }
    if settings.device_gray {
        ratios.push(g0 / k100); // CMYK 100 K → gray 0
        if settings.rewrite_black {
            ratios.push(g_lvl / k100);
        }
    }
    let lo = ratios.iter().cloned().fold(f32::INFINITY, f32::min);
    let hi = ratios.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    InkRange { lo, hi }
}

/// Ink (1 − luma) of `0 0 0 1 k`, `0 0 0 K k`, `0 g`, `1−K g` as rendered by hayro.
fn calibrate(k: f64) -> Option<[f32; 4]> {
    let mut doc = Document::with_version("1.4");
    let content = format!("0 0 0 1 k 0 0 20 20 re f 0 0 0 {k:.4} k 20 0 20 20 re f 0 g 40 0 20 20 re f {:.4} g 60 0 20 20 re f", 1.0 - k);
    let cid = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "MediaBox" => vec![0.into(), 0.into(), 80.into(), 20.into()], "Contents" => cid,
    });
    doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }));
    let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    doc.trailer.set("Root", catalog);
    let pdf = open_pdf(owned_doc_to_pdf_bytes(doc).ok()?).ok()?;
    let r = render_page(&pdf, 1, Some(1.0)).ok()?;
    let l = r.luma();
    let at = |x: usize| 1.0 - f32::from(l[10 * r.w + x]) / 255.0;
    Some([at(10), at(30), at(50), at(70)])
}

// ───────────────────────────── image filters ─────────────────────────────

fn filter_1d(src: &[u8], w: usize, h: usize, r: usize, horizontal: bool, max: bool) -> Vec<u8> {
    let mut out = vec![0u8; src.len()];
    for y in 0..h {
        for x in 0..w {
            let (lo, hi, fixed) = if horizontal { (x.saturating_sub(r), (x + r).min(w - 1), y) } else { (y.saturating_sub(r), (y + r).min(h - 1), x) };
            let mut v = if max { 0u8 } else { 255u8 };
            for k in lo..=hi {
                let s = if horizontal { src[fixed * w + k] } else { src[k * w + fixed] };
                v = if max { v.max(s) } else { v.min(s) };
            }
            out[y * w + x] = v;
        }
    }
    out
}

/// Square min (`max == false`) or max filter of radius `r`, borders clamped.
fn box_filter(src: &[u8], w: usize, h: usize, r: usize, max: bool) -> Vec<u8> {
    let t = filter_1d(src, w, h, r, true, max);
    filter_1d(&t, w, h, r, false, max)
}

/// Low-pass for the correlation: separable box blur of radius `r` applied twice (a tent of
/// support 4r + 1; one box alone lets ≈ 17 % of a 3 px period through, two ≈ 3 %).
fn box_blur(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let once = box_blur_once(src, w, h, r);
    box_blur_once(&once, w, h, r)
}

/// Separable box blur of radius `r`, borders clamped.
fn box_blur_once(src: &[f32], w: usize, h: usize, r: usize) -> Vec<f32> {
    let pass = |src: &[f32], horizontal: bool| -> Vec<f32> {
        let mut out = vec![0f32; src.len()];
        let (outer, inner) = if horizontal { (h, w) } else { (w, h) };
        let at = |o: usize, i: usize| if horizontal { o * w + i } else { i * w + o };
        let mut acc = vec![0f32; inner + 1];
        for o in 0..outer {
            // prefix sums along the line
            for i in 0..inner {
                acc[i + 1] = acc[i] + src[at(o, i)];
            }
            for i in 0..inner {
                let lo = i.saturating_sub(r);
                let hi = (i + r + 1).min(inner);
                out[at(o, i)] = (acc[hi] - acc[lo]) / (hi - lo) as f32;
            }
        }
        out
    };
    let t = pass(src, true);
    pass(&t, false)
}

fn diff_image(a: &[u8], b: &[u8], w: usize, h: usize) -> GrayDebugImage {
    GrayDebugImage { width: w as u32, height: h as u32, pixels: a.iter().zip(b).map(|(x, y)| 255 - (u32::from(x.abs_diff(*y)) * 4).min(255) as u8).collect() }
}

fn debug_triple(a: &[u8], b: &[u8], w: usize, h: usize) -> (GrayDebugImage, GrayDebugImage, GrayDebugImage) {
    (
        GrayDebugImage { width: w as u32, height: h as u32, pixels: a.to_vec() },
        GrayDebugImage { width: w as u32, height: h as u32, pixels: b.to_vec() },
        diff_image(a, b, w, h),
    )
}

// ───────────────────────────── checks ─────────────────────────────

struct PageCtx<'a> {
    page: u32,
    capture_debug: bool,
    settings: &'a Settings,
    ink: InkRange,
}

impl PageCtx<'_> {
    fn fail(&self, kind: ConformanceFailureKind, detail: String, dbg: impl FnOnce() -> (GrayDebugImage, GrayDebugImage, GrayDebugImage)) -> ConformanceError {
        ConformanceError::Failed(ConformanceFailure { page: self.page, kind, detail, debug_images: self.capture_debug.then(dbg) })
    }
}

/// Check 1A: renders without the touched bitmaps must be identical.
fn check_non_bitmap(cx: &PageCtx<'_>, a: &Raster, b: &Raster) -> Result<(), ConformanceError> {
    if (a.w, a.h) != (b.w, b.h) {
        return Err(cx.fail(ConformanceFailureKind::Overlay, format!("page size changed ({}×{} px → {}×{} px)", a.w, a.h, b.w, b.h), || {
            (GrayDebugImage { width: 0, height: 0, pixels: vec![] }, GrayDebugImage { width: 0, height: 0, pixels: vec![] }, GrayDebugImage { width: 0, height: 0, pixels: vec![] })
        }));
    }
    if a.rgba == b.rgba {
        return Ok(());
    }
    let mut count = 0usize;
    let mut first = (0, 0);
    let mut max_d = 0u8;
    for (i, (pa, pb)) in a.rgba.as_chunks::<4>().0.iter().zip(b.rgba.as_chunks::<4>().0).enumerate() {
        let d = pa.iter().zip(pb).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        if d > 0 {
            if count == 0 {
                first = (i % a.w, i / a.w);
            }
            count += 1;
            max_d = max_d.max(d);
        }
    }
    let (la, lb) = (a.luma(), b.luma());
    Err(cx.fail(
        ConformanceFailureKind::Overlay,
        format!("texts / vector graphics differ without the bitmaps: {count} px (max Δ {max_d}), first at px ({}, {})", first.0, first.1),
        || debug_triple(&la, &lb, a.w, a.h),
    ))
}

/// Check 1B on the full renders. `a` = original without bitmaps, `e` = expected original,
/// `o` = processed (lumas).
fn check_overlay(cx: &PageCtx<'_>, a: &[u8], e: &[u8], o: &[u8], w: usize, h: usize) -> Result<(), ConformanceError> {
    // 1) white paper (5×5 neighbourhood) must not get dark
    let e_min = box_filter(e, w, h, 2, false);
    let mut darkened = 0usize;
    let mut first = None;
    for i in 0..e.len() {
        if e_min[i] >= 253 && o[i] < 240 {
            darkened += 1;
            first.get_or_insert((i % w, i / w));
        }
    }
    if let Some((x, y)) = first {
        return Err(cx.fail(
            ConformanceFailureKind::Overlay,
            format!("a bitmap darkens white paper (balloon / outside its clip): {darkened} px, first at px ({x}, {y})"),
            || debug_triple(e, o, w, h),
        ));
    }

    // 2) dark non-bitmap artwork (text, borders) away from any bitmap must stay as it was
    let bitmap_influence: Vec<u8> = a.iter().zip(e).map(|(x, y)| if x.abs_diff(*y) > 4 { 255 } else { 0 }).collect();
    let near_bitmap = box_filter(&bitmap_influence, w, h, 2, true);
    let a_max3 = box_filter(a, w, h, 1, true);
    let is_art = |i: usize| a[i] < 200 && near_bitmap[i] == 0;
    let delta = |i: usize| o[i].abs_diff(e[i]);
    let mut bad = 0usize;
    let mut first = None;
    let mut max_d = 0u8;
    for y in 0..h {
        for x in 0..w {
            let i = y * w + x;
            if !is_art(i) {
                continue;
            }
            let d = delta(i);
            let interior = a_max3[i] < 180;
            let block = x + 1 < w && y + 1 < h && [i, i + 1, i + w, i + w + 1].iter().all(|&j| is_art(j) && delta(j) > 8);
            if d > 20 || (interior && d > 12) || block {
                bad += 1;
                max_d = max_d.max(d);
                first.get_or_insert((x, y));
            }
        }
    }
    if let Some((x, y)) = first {
        return Err(cx.fail(
            ConformanceFailureKind::Overlay,
            format!("dark texts / graphics changed (covered or moved): {bad} px (max Δ {max_d}), first at px ({x}, {y})"),
            || debug_triple(e, o, w, h),
        ));
    }
    Ok(())
}

/// Check 2A: page-space geometry of a replaced draw.
fn check_geometry(cx: &PageCtx<'_>, c: &ReplacedImageCheck, e: &[u8], o: &[u8], w: usize, h: usize) -> Result<(), ConformanceError> {
    let ro = Rect::placed(Affine::from_array(c.orig_ctm));
    let rt = Rect::placed(Affine::from_array(c.target_ctm));
    let (cxo, cyo) = ((ro.min_x + ro.max_x) * 0.5, (ro.min_y + ro.max_y) * 0.5);
    let (cxt, cyt) = ((rt.min_x + rt.max_x) * 0.5, (rt.min_y + rt.max_y) * 0.5);
    if (cxo - cxt).abs() > 0.20 || (cyo - cyt).abs() > 0.20 {
        return Err(cx.fail(
            ConformanceFailureKind::Image,
            format!("resampled image moved: centre ({cxo:.2}, {cyo:.2}) pt → ({cxt:.2}, {cyt:.2}) pt"),
            || debug_triple(e, o, w, h),
        ));
    }
    let rem = c.rotation.rem_euclid(90.0);
    let orthogonal = rem < 0.01 || rem > 89.99;
    let min_res = c.page_res_x.min(c.page_res_y);
    let tol = if orthogonal && min_res > 0.0 && min_res.is_finite() { 72.0 / min_res + 0.15 } else { 0.75 };
    if (ro.width() - rt.width()).abs() > tol || (ro.height() - rt.height()).abs() > tol {
        return Err(cx.fail(
            ConformanceFailureKind::Image,
            format!(
                "resampled image size changed: {:.2}×{:.2} pt → {:.2}×{:.2} pt (tolerance {tol:.2} pt)",
                ro.width(),
                ro.height(),
                rt.width(),
                rt.height()
            ),
            || debug_triple(e, o, w, h),
        ));
    }
    Ok(())
}

fn empty_debug() -> (GrayDebugImage, GrayDebugImage, GrayDebugImage) {
    let e = GrayDebugImage { width: 0, height: 0, pixels: vec![] };
    (e.clone(), e.clone(), e)
}

#[derive(Clone, Copy)]
struct Region {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Region {
    fn w(&self) -> usize {
        self.x1 - self.x0
    }
    fn h(&self) -> usize {
        self.y1 - self.y0
    }
}

/// Zero-mean normalized cross-correlation of `a` over `r` with `b` shifted by (dx, dy).
fn ncc(a: &[f32], b: &[f32], (w, h): (usize, usize), r: Region, (dx, dy): (i32, i32), stride: usize) -> f64 {
    let (mut n, mut sa, mut sb, mut saa, mut sbb, mut sab) = (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    let mut y = r.y0;
    while y < r.y1 {
        let by = (y as i64 + i64::from(dy)).clamp(0, h as i64 - 1) as usize;
        let mut x = r.x0;
        while x < r.x1 {
            let bx = (x as i64 + i64::from(dx)).clamp(0, w as i64 - 1) as usize;
            let va = f64::from(a[y * w + x]);
            let vb = f64::from(b[by * w + bx]);
            n += 1.0;
            sa += va;
            sb += vb;
            saa += va * va;
            sbb += vb * vb;
            sab += va * vb;
            x += stride;
        }
        y += stride;
    }
    if n < 2.0 {
        return 1.0;
    }
    let va = saa - sa * sa / n;
    let vb = sbb - sb * sb / n;
    if va <= 1e-9 || vb <= 1e-9 {
        return 0.0;
    }
    (sab - sa * sb / n) / (va * vb).sqrt()
}

/// The full renders of one page used by check 2B.
struct PageRenders<'a> {
    w: usize,
    h: usize,
    /// PDF user space → pixel.
    to_px: &'a [f64; 6],
    /// Ink (1 − luma/255) of the non-bitmap page background (`orig_nb`), expected original, and output.
    ink_nb: &'a [f32],
    ink_orig: &'a [f32],
    ink_out: &'a [f32],
    /// The same, low-passed (`NCC_BLUR_RADIUS`), for the correlation.
    smooth_orig: &'a [f32],
    smooth_out: &'a [f32],
    /// Lumas, for the debug images.
    luma_orig: &'a [u8],
    luma_out: &'a [u8],
}

/// Check 2B: visual match of one replaced draw on the interpolated renders (`ink` maps).
fn check_image_visual(cx: &PageCtx<'_>, c: &ReplacedImageCheck, pr: &PageRenders<'_>) -> Result<(), ConformanceError> {
    let PageRenders { w, h, to_px: t, ink_nb, ink_orig: ia, ink_out: ib, smooth_orig: sa, smooth_out: sb, luma_orig: e, luma_out: o } = *pr;
    let s = cx.settings;
    let (mut r, what) = if c.tiled {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                if (ia[idx] - ink_nb[idx]).abs() > 0.01 || (ib[idx] - ink_nb[idx]).abs() > 0.01 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x0 >= x1 || y0 >= y1 {
            return Ok(());
        }
        (Region { x0, y0, x1, y1 }, "tiled pattern image".to_string())
    } else {
        let placed = Rect::placed(Affine::from_array(c.orig_ctm));
        let (fx0, fy0, fx1, fy1) = rect_to_px(t, &placed);
        let r = Region {
            x0: fx0.floor().clamp(0.0, w as f64) as usize,
            y0: fy0.floor().clamp(0.0, h as f64) as usize,
            x1: fx1.ceil().clamp(0.0, w as f64) as usize,
            y1: fy1.ceil().clamp(0.0, h as f64) as usize,
        };
        (r, format!("image at ({:.1}, {:.1})–({:.1}, {:.1}) pt", placed.min_x, placed.min_y, placed.max_x, placed.max_y))
    };
    if r.x1 <= r.x0 || r.y1 <= r.y0 {
        return Ok(()); // outside the rendered page
    }
    // the image border is anti-aliased in both renders: leave it out when there is room
    if r.w() >= 8 {
        r.x0 += 1;
        r.x1 -= 1;
    }
    if r.h() >= 8 {
        r.y0 += 1;
        r.y1 -= 1;
    }
    if r.w() < 2 || r.h() < 2 {
        return Ok(());
    }

    // ── correlation ──
    let n_all = (r.w() * r.h()) as f64;
    let mean = (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y))).map(|(x, y)| f64::from(sa[y * w + x])).sum::<f64>() / n_all;
    let var = (r.y0..r.y1).flat_map(|y| (r.x0..r.x1).map(move |x| (x, y))).map(|(x, y)| (f64::from(sa[y * w + x]) - mean).powi(2)).sum::<f64>() / n_all;
    let mut ncc_r = r;
    let mut active_var = var;
    if active_var.sqrt() <= 0.015 {
        // Sparse page (nearly all paper white): restrict NCC to the bounding box of active strokes.
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for y in r.y0..r.y1 {
            for x in r.x0..r.x1 {
                let idx = y * w + x;
                if (f64::from(sa[idx]) - mean).abs() > 0.02 || (f64::from(sb[idx]) - mean).abs() > 0.02 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x0 < x1 && y0 < y1 {
            let pad = SHIFT_RANGE as usize + 2;
            let sub = Region {
                x0: x0.saturating_sub(pad).max(r.x0),
                y0: y0.saturating_sub(pad).max(r.y0),
                x1: (x1 + pad).min(r.x1),
                y1: (y1 + pad).min(r.y1),
            };
            if sub.w() >= 4 && sub.h() >= 4 {
                let sn = (sub.w() * sub.h()) as f64;
                let sm = (sub.y0..sub.y1).flat_map(|y| (sub.x0..sub.x1).map(move |x| (x, y))).map(|(x, y)| f64::from(sa[y * w + x])).sum::<f64>() / sn;
                let sv = (sub.y0..sub.y1).flat_map(|y| (sub.x0..sub.x1).map(move |x| (x, y))).map(|(x, y)| (f64::from(sa[y * w + x]) - sm).powi(2)).sum::<f64>() / sn;
                if sv.sqrt() > 0.015 {
                    ncc_r = sub;
                    active_var = sv;
                }
            }
        }
    }
    if active_var.sqrt() > 0.015 {
        let n = (ncc_r.w() * ncc_r.h()) as f64;
        let stride = ((n / NCC_MAX_SAMPLES as f64).sqrt().ceil() as usize).max(1);
        let ncc00 = ncc(sa, sb, (w, h), ncc_r, (0, 0), stride);
        if ncc00 < 0.0 {
            return Err(cx.fail(ConformanceFailureKind::Image, format!("{what}: inverted (NCC {ncc00:.3}), likely a wrong /Decode polarity"), || debug_triple(e, o, w, h)));
        }
        let strong = s.lighten_solid_blacks || s.black_lift > 0.05 || c.resize_factor > 2.5;
        let min_ncc = if strong { 0.75 } else { 0.85 };
        if ncc00 < min_ncc {
            return Err(cx.fail(ConformanceFailureKind::Image, format!("{what}: does not match the original (NCC {ncc00:.3} < {min_ncc})"), || debug_triple(e, o, w, h)));
        }
        let mut best = (0i32, 0i32, ncc00);
        for dy in -SHIFT_RANGE..=SHIFT_RANGE {
            for dx in -SHIFT_RANGE..=SHIFT_RANGE {
                if dx == 0 && dy == 0 {
                    continue;
                }
                let v = ncc(sa, sb, (w, h), ncc_r, (dx, dy), stride);
                if v > best.2 {
                    best = (dx, dy, v);
                }
            }
        }
        if (best.0.abs() >= 2 || best.1.abs() >= 2) && best.2 > ncc00 + 0.015 {
            return Err(cx.fail(
                ConformanceFailureKind::Image,
                format!("{what}: shifted by ({}, {}) px at 144 dpi (NCC {:.3} vs {ncc00:.3} in place)", best.0, best.1, best.2),
                || debug_triple(e, o, w, h),
            ));
        }
    }

    // ── mean ink per cell (calibrated against `ink_nb` so colored backgrounds / overprint / Multiply work) ──
    let nx = (r.w() / 4).clamp(1, 8);
    let ny = (r.h() / 4).clamp(1, 8);
    let holes = if s.lighten_solid_blacks { s.black_coverage.clamp(0.0, 1.0) as f32 } else { 1.0 };
    let lift_tol = s.black_lift.max(0.0) * 0.5 + if s.adaptive_downscale { 0.08 } else { 0.0 };
    let (k_lo, k_hi) = (cx.ink.lo, cx.ink.hi);
    let mut excess_mae = 0f32;
    for gy in 0..ny {
        for gx in 0..nx {
            let cell = Region {
                x0: r.x0 + r.w() * gx / nx,
                x1: r.x0 + r.w() * (gx + 1) / nx,
                y0: r.y0 + r.h() * gy / ny,
                y1: r.y0 + r.h() * (gy + 1) / ny,
            };
            let cn = (cell.w() * cell.h()).max(1) as f32;
            let (mut so, mut sn, mut sb_bg) = (0f32, 0f32, 0f32);
            for y in cell.y0..cell.y1 {
                for x in cell.x0..cell.x1 {
                    let idx = y * w + x;
                    so += ia[idx];
                    sn += ib[idx];
                    sb_bg += ink_nb[idx];
                }
            }
            let (m_orig, m_out, m_bg) = (so / cn, sn / cn, sb_bg / cn);
            let band_lo = m_orig * (k_lo * holes).min(1.0) - lift_tol;
            let band_hi = (k_hi.max(1.0) * m_orig).max(m_bg);
            let lower = band_lo - 0.09;
            let upper = band_hi + 0.09;
            if m_out > upper || m_out < lower {
                return Err(cx.fail(
                    ConformanceFailureKind::Image,
                    format!("{what}: cell {gx},{gy} ink {m_out:.3} outside {lower:.3}…{upper:.3} (original {m_orig:.3})"),
                    || debug_triple(e, o, w, h),
                ));
            }
            let dist = if m_out < band_lo {
                band_lo - m_out
            } else if m_out > band_hi {
                m_out - band_hi
            } else {
                0.0
            };
            excess_mae += dist;
        }
    }
    let cells = (nx * ny) as f32;
    let mae = excess_mae / cells;
    let mae_tol = 0.06;
    if mae > mae_tol {
        return Err(cx.fail(
            ConformanceFailureKind::Image,
            format!("{what}: cell inks differ from the original (mean excess {mae:.3} > {mae_tol:.3})"),
            || debug_triple(e, o, w, h),
        ));
    }
    Ok(())
}

struct Docs {
    orig_nb: Pdf,
    out_nb: Pdf,
    orig_exp: Pdf,
    out: Pdf,
}

fn check_page(docs: &Docs, page: u32, checks: &[&ReplacedImageCheck], cx: &PageCtx<'_>, cancel: &AtomicBool) -> Result<(), ConformanceError> {
    let cancelled = || if cancel.load(Ordering::Relaxed) { Err(ConformanceError::Cancelled) } else { Ok(()) };
    let scale = {
        let pages = docs.out.pages();
        let p = pages.get(page as usize - 1).ok_or_else(|| ConformanceError::Internal(format!("page {page} missing in the processed render")))?;
        page_scale(p)
    };
    let render = |pdf: &Pdf| render_page(pdf, page, Some(scale)).map_err(ConformanceError::Internal);

    // ── 1A ──
    let a = render(&docs.orig_nb)?;
    cancelled()?;
    let b = render(&docs.out_nb)?;
    check_non_bitmap(cx, &a, &b)?;
    drop(b);
    cancelled()?;

    // ── 1B ──
    let a_l = a.luma();
    drop(a);
    let e_r = render(&docs.orig_exp)?;
    let (ew, eh, t, e) = (e_r.w, e_r.h, e_r.to_px, e_r.luma());
    drop(e_r);
    cancelled()?;
    let o_r = render(&docs.out)?;
    let (ow, oh, o) = (o_r.w, o_r.h, o_r.luma());
    drop(o_r);
    if (ew, eh) != (ow, oh) || (ew, eh) != (a_l.len() / eh.max(1), eh) {
        return Err(cx.fail(ConformanceFailureKind::Overlay, "page size changed".into(), empty_debug));
    }
    let (w, h) = (ew, eh);
    // 2A first: a wrong placement is an image problem even when it also shows as overlay
    for c in checks {
        check_geometry(cx, c, &e, &o, w, h)?;
    }
    check_overlay(cx, &a_l, &e, &o, w, h)?;
    cancelled()?;

    // ── 2B ──
    if checks.is_empty() {
        return Ok(());
    }
    let ink = |l: &[u8]| l.iter().map(|&v| 1.0 - f32::from(v) / 255.0).collect::<Vec<f32>>();
    let ink_nb = ink(&a_l);
    drop(a_l);
    let (ia, ib) = (ink(&e), ink(&o));
    let (sa, sb) = (box_blur(&ia, w, h, NCC_BLUR_RADIUS), box_blur(&ib, w, h, NCC_BLUR_RADIUS));
    let pr = PageRenders { w, h, to_px: &t, ink_nb: &ink_nb, ink_orig: &ia, ink_out: &ib, smooth_orig: &sa, smooth_out: &sb, luma_orig: &e, luma_out: &o };
    let mut checked_tiled = false;
    for c in checks {
        if c.tiled {
            if checked_tiled {
                continue;
            }
            checked_tiled = true;
        }
        cancelled()?;
        check_image_visual(cx, c, &pr)?;
    }
    Ok(())
}

/// Renders and compares every modified page; returns how many pages were verified.
pub fn verify_modified_pages(
    orig_doc: &Document,
    out_doc: &Document,
    plan: &ConformancePlan,
    settings: &Settings,
    capture_debug: bool,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<usize, ConformanceError> {
    if plan.modified_pages.is_empty() {
        return Ok(0);
    }
    verify_modified_pages_owned(orig_doc.clone(), out_doc, plan, settings, capture_debug, cancel, progress)
}

/// Like [`verify_modified_pages`], taking ownership of `orig_doc` so it can be stripped of
/// unverified pages and dropped before `out_doc` is serialized (lowers peak RAM on large books).
pub fn verify_modified_pages_owned(
    mut orig_doc: Document,
    out_doc: &Document,
    plan: &ConformancePlan,
    settings: &Settings,
    capture_debug: bool,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<usize, ConformanceError> {
    let mut pages = plan.modified_pages.clone();
    pages.sort_unstable();
    pages.dedup();
    pages.retain(|&p| p > 0);
    if pages.is_empty() {
        return Ok(0);
    }
    let cancelled = || if cancel.load(Ordering::Relaxed) { Err(ConformanceError::Cancelled) } else { Ok(()) };
    let page_count = out_doc.get_pages().len() as u32;
    if orig_doc.get_pages().len() as u32 != page_count {
        return Err(ConformanceError::Internal("page count differs between original and processed document".into()));
    }
    pages.retain(|&p| p <= page_count);
    let keep_set: HashSet<u32> = pages.iter().copied().collect();

    // Serialize the four documents sequentially, dropping unverified pages and releasing `orig_doc`
    // before cloning/trimming `out_doc` to halve peak memory on multi-hundred-page books.
    let open = |d: Document| owned_doc_to_pdf_bytes(d).and_then(open_pdf).map_err(ConformanceError::Internal);
    cancelled()?;
    strip_unverified_pages(&mut orig_doc, &keep_set);
    let orig_nb = open(without_images(&orig_doc, &plan.touched_orig_xobjects))?;
    cancelled()?;
    let orig_exp = if plan.removed_draws.is_empty() {
        open(orig_doc)?
    } else {
        let exp = expected_original(orig_doc, &plan.removed_draws).map_err(ConformanceError::Internal)?;
        open(exp)?
    };
    cancelled()?;
    let mut out_trimmed = out_doc.clone();
    strip_unverified_pages(&mut out_trimmed, &keep_set);
    let out_nb = open(without_images(&out_trimmed, &plan.touched_out_xobjects))?;
    cancelled()?;
    let out = open(out_trimmed)?;
    let docs = Docs { orig_nb, out_nb, orig_exp, out };
    let ink = ink_range(settings);

    let mut by_page: HashMap<u32, Vec<&ReplacedImageCheck>> = HashMap::new();
    for c in &plan.replaced_images {
        by_page.entry(c.page).or_default().push(c);
    }

    let total = pages.len();
    progress(0, total);
    let done = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failures: Mutex<Vec<ConformanceError>> = Mutex::new(Vec::new());
    let max_page_px = pages
        .iter()
        .filter_map(|&p| docs.out.pages().get(p as usize - 1))
        .map(|page| {
            let (pw, ph) = page.render_dimensions();
            let s = f64::from(page_scale(page));
            f64::from(pw) * s * f64::from(ph) * s
        })
        .fold(0.0f64, f64::max);
    let mut threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
    if max_page_px > 10_000_000.0 {
        threads = threads.min(2);
    }
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| ConformanceError::Internal(e.to_string()))?;
    let empty: Vec<&ReplacedImageCheck> = Vec::new();
    pool.install(|| {
        pages.par_iter().for_each(|&page| {
            if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                return;
            }
            let cx = PageCtx { page, capture_debug, settings, ink };
            let checks = by_page.get(&page).unwrap_or(&empty);
            match check_page(&docs, page, checks, &cx, cancel) {
                Ok(()) => {
                    let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                    progress(n, total);
                }
                Err(e) => {
                    stop.store(true, Ordering::Relaxed);
                    failures.lock().unwrap_or_else(|p| p.into_inner()).push(e);
                }
            }
        });
    });
    cancelled()?;
    let mut failures = failures.into_inner().unwrap_or_else(|p| p.into_inner());
    if !failures.is_empty() {
        // report the first page that failed (internal errors after real failures)
        failures.sort_by_key(|f| match f {
            ConformanceError::Failed(x) => (0, x.page),
            ConformanceError::Internal(_) => (1, 0),
            ConformanceError::Cancelled => (2, 0),
        });
        return Err(failures.remove(0));
    }
    Ok(done.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a one-page document; returns (doc, page id).
    fn one_page(media: [f64; 4], crop: Option<[f64; 4]>, rotate: i64, content: &str, xobjects: lopdf::Dictionary) -> (Document, ObjectId) {
        let mut doc = Document::with_version("1.5");
        let cid = doc.add_object(Stream::new(dictionary! {}, content.as_bytes().to_vec()));
        let pages_id = doc.new_object_id();
        let arr = |r: [f64; 4]| r.iter().map(|&v| Object::Real(v as f32)).collect::<Vec<_>>();
        let mut page = dictionary! {
            "Type" => "Page", "Parent" => pages_id, "MediaBox" => arr(media), "Contents" => cid,
            "Resources" => dictionary! { "XObject" => xobjects },
        };
        if let Some(c) = crop {
            page.set("CropBox", arr(c));
        }
        if rotate != 0 {
            page.set("Rotate", rotate);
        }
        let page_id = doc.add_object(page);
        doc.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }));
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        (doc, page_id)
    }

    fn lum(r: &Raster, x: f64, y: f64) -> u8 {
        let l = r.luma();
        l[(y as usize).min(r.h - 1) * r.w + (x as usize).min(r.w - 1)]
    }

    /// The page-space → pixel mapping follows hayro for CropBox / MediaBox origins and /Rotate.
    #[test]
    fn page_mapping_handles_crop_origin_and_rotation() {
        for rotate in [0, 90, 180, 270] {
            let media = [100.0, 200.0, 400.0, 600.0];
            let crop = Some([120.0, 230.0, 380.0, 580.0]);
            // black square 40×40 pt at (150, 260) in user space, off-centre so a wrong rotation shows
            let (doc, _) = one_page(media, crop, rotate, "0 g 150 260 40 40 re f", dictionary! {});
            let pdf = open_pdf(doc_to_pdf_bytes(&doc).unwrap()).unwrap();
            let r = render_page(&pdf, 1, Some(2.0)).unwrap();
            let (x0, y0, x1, y1) = rect_to_px(&r.to_px, &Rect::from_corners(150.0, 260.0, 190.0, 300.0));
            assert!((x1 - x0 - 80.0).abs() < 1e-6 && (y1 - y0 - 80.0).abs() < 1e-6, "rot {rotate}");
            let (w, h) = if rotate % 180 == 0 { (520, 700) } else { (700, 520) };
            assert_eq!((r.w, r.h), (w, h), "rot {rotate}");
            assert!(lum(&r, (x0 + x1) / 2.0, (y0 + y1) / 2.0) < 10, "rot {rotate}: centre not black");
            assert!(lum(&r, x0 + 2.0, y0 + 2.0) < 10 && lum(&r, x1 - 2.0, y1 - 2.0) < 10, "rot {rotate}: corners");
            assert!(lum(&r, x0 - 3.0, (y0 + y1) / 2.0) > 245 && lum(&r, x1 + 3.0, (y0 + y1) / 2.0) > 245, "rot {rotate}: outside x");
            assert!(lum(&r, (x0 + x1) / 2.0, y0 - 3.0) > 245 && lum(&r, (x0 + x1) / 2.0, y1 + 3.0) > 245, "rot {rotate}: outside y");
        }
    }

    /// A 64×64 1-bit stencil with a non-periodic block pattern (8×8 blocks).
    fn pattern(invert: bool) -> Vec<u8> {
        let mut seed = 12345u32;
        let mut blocks = [[false; 8]; 8];
        for row in blocks.iter_mut() {
            for b in row.iter_mut() {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                *b = (seed >> 16) & 1 == 1;
            }
        }
        let mut data = vec![0u8; 8 * 64];
        for y in 0..64 {
            for x in 0..64 {
                // stencil: 0 = paint (Decode [0 1])
                let paint = blocks[y / 8][x / 8] != invert;
                if !paint {
                    data[y * 8 + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        data
    }

    fn stencil(data: Vec<u8>) -> Stream {
        Stream::new(dictionary! { "Type" => "XObject", "Subtype" => "Image", "Width" => 64, "Height" => 64, "ImageMask" => true, "BitsPerComponent" => 1 }, data)
    }

    const BALLOON: &str = "1 g 300 300 120 60 re f 0 g 2 w 300 300 120 60 re S 310 320 100 4 re f";

    /// Original: image at (100,100) 128×128 pt, balloon with a "text line" on the right.
    fn original() -> (Document, ObjectId, ObjectId) {
        let mut doc = Document::with_version("1.5");
        let im = doc.add_object(stencil(pattern(false)));
        let content = format!("q 128 0 0 128 100 100 cm /Im0 Do Q {BALLOON}");
        let (mut d, page) = one_page([0.0, 0.0, 500.0, 500.0], None, 0, &content, dictionary! { "Im0" => im });
        // move the image object into the page document
        let st = doc.objects.remove(&im).unwrap();
        let im2 = d.add_object(st);
        let page_dict = d.get_dictionary_mut(page).unwrap();
        page_dict.set("Resources", dictionary! { "XObject" => dictionary! { "Im0" => im2 } });
        (d, page, im2)
    }

    /// Processed: a new image object `JBJ_Im0_1` drawn with `ctm`, extra content appended.
    fn processed(orig: &Document, page: ObjectId, ctm: [f64; 6], data: Vec<u8>, extra_before: &str, extra_after: &str, balloon: &str) -> (Document, ObjectId) {
        let mut out = orig.clone();
        let new_im = out.add_object(stencil(data));
        let m: Vec<String> = ctm.iter().map(|v| format!("{v}")).collect();
        let content = format!("{extra_before} q {} cm /JBJ_Im0_1 Do Q {balloon} {extra_after}", m.join(" "));
        let cid = out.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let pd = out.get_dictionary_mut(page).unwrap();
        pd.set("Contents", cid);
        pd.set("Resources", dictionary! { "XObject" => dictionary! { "JBJ_Im0_1" => new_im } });
        (out, new_im)
    }

    const ORIG_CTM: [f64; 6] = [128.0, 0.0, 0.0, 128.0, 100.0, 100.0];

    fn run(orig: &Document, orig_im: ObjectId, out: &Document, out_im: ObjectId, target: [f64; 6]) -> Result<usize, ConformanceError> {
        let plan = ConformancePlan {
            modified_pages: vec![1, 1],
            touched_orig_xobjects: [orig_im].into_iter().collect(),
            touched_out_xobjects: [out_im].into_iter().collect(),
            replaced_images: vec![ReplacedImageCheck {
                page: 1,
                orig_ctm: ORIG_CTM,
                target_ctm: target,
                rotation: 0.0,
                page_res_x: 600.0,
                page_res_y: 600.0,
                resize_factor: 1.0,
                tiled: false,
            }],
            removed_draws: vec![],
        };
        verify_modified_pages(orig, out, &plan, &Settings::default(), true, &AtomicBool::new(false), &|_, _| {})
    }

    fn kind(r: Result<usize, ConformanceError>) -> ConformanceFailureKind {
        match r {
            Err(ConformanceError::Failed(f)) => {
                let (a, b, d) = f.debug_images.as_ref().expect("debug images");
                assert_eq!((a.pixels.len(), b.pixels.len()), (d.pixels.len(), d.pixels.len()));
                f.kind
            }
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn identical_replacement_passes() {
        let (orig, page, im) = original();
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(false), "", "", BALLOON);
        assert_eq!(run(&orig, im, &out, new_im, ORIG_CTM).unwrap(), 1);
    }

    #[test]
    fn untouched_plan_checks_nothing() {
        let (orig, _, _) = original();
        let plan = ConformancePlan::default();
        assert_eq!(verify_modified_pages(&orig, &orig, &plan, &Settings::default(), false, &AtomicBool::new(false), &|_, _| {}).unwrap(), 0);
    }

    #[test]
    fn moved_text_is_an_overlay_failure() {
        let (orig, page, im) = original();
        let moved = "1 g 300 300 120 60 re f 0 g 2 w 300 300 120 60 re S 311 320 100 4 re f";
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(false), "", "", moved);
        assert_eq!(kind(run(&orig, im, &out, new_im, ORIG_CTM)), ConformanceFailureKind::Overlay);
    }

    #[test]
    fn bitmap_over_balloon_is_an_overlay_failure() {
        let (orig, page, im) = original();
        // the image drawn again after the balloon, over it (z-order broken)
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(false), "", "q 128 0 0 128 300 280 cm /JBJ_Im0_1 Do Q", BALLOON);
        assert_eq!(kind(run(&orig, im, &out, new_im, ORIG_CTM)), ConformanceFailureKind::Overlay);
    }

    #[test]
    fn shifted_image_is_an_image_failure() {
        let (orig, page, im) = original();
        // 1 pt = 2 px at 144 dpi: too little for the paper rule, caught by the correlation
        let shifted = [128.0, 0.0, 0.0, 128.0, 101.0, 100.0];
        let (out, new_im) = processed(&orig, page, shifted, pattern(false), "", "", BALLOON);
        match run(&orig, im, &out, new_im, ORIG_CTM) {
            Err(ConformanceError::Failed(f)) => {
                assert_eq!(f.kind, ConformanceFailureKind::Image);
                assert!(f.detail.contains("shifted"), "{}", f.detail);
            }
            other => panic!("{other:?}"),
        }
        // the declared geometry alone is caught too (2A)
        let r = run(&orig, im, &out, new_im, shifted);
        match r {
            Err(ConformanceError::Failed(f)) => assert!(f.detail.contains("moved"), "{}", f.detail),
            other => panic!("{other:?}"),
        }
        // a bigger shift darkens paper next to the image: blocked as well
        let far = [128.0, 0.0, 0.0, 128.0, 104.0, 100.0];
        let (out, new_im) = processed(&orig, page, far, pattern(false), "", "", BALLOON);
        assert!(matches!(run(&orig, im, &out, new_im, ORIG_CTM), Err(ConformanceError::Failed(_))));
    }

    #[test]
    fn inverted_image_is_blocked() {
        let (orig, page, im) = original();
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(true), "", "", BALLOON);
        assert!(matches!(run(&orig, im, &out, new_im, ORIG_CTM), Err(ConformanceError::Failed(_))));
    }

    /// 2B on synthetic ink maps (identity page mapping, image at 20..70 px).
    fn visual(ib_of: impl Fn(&[f32], usize, usize) -> f32, s: &Settings) -> Result<(), ConformanceError> {
        visual_with(false, ib_of, s)
    }

    fn visual_with(smooth: bool, ib_of: impl Fn(&[f32], usize, usize) -> f32, s: &Settings) -> Result<(), ConformanceError> {
        let (w, h) = (100usize, 100usize);
        let mut ia = vec![0f32; w * h];
        let mut seed = 7u32;
        let mut blocks = [[0f32; 10]; 10];
        for row in blocks.iter_mut() {
            for b in row.iter_mut() {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                *b = if (seed >> 16) & 1 == 1 { 1.0 } else { 0.0 };
            }
        }
        for y in 20..70 {
            for x in 20..70 {
                ia[y * w + x] = if smooth {
                    let (fx, fy) = (x as f32, y as f32);
                    0.5 + 0.25 * (fx * 0.12 + 0.3).sin() + 0.2 * (fy * 0.1 + fx * 0.03).sin()
                } else {
                    blocks[(y - 20) / 5][(x - 20) / 5]
                };
            }
        }
        let ib: Vec<f32> = (0..w * h).map(|i| ib_of(&ia, i % w, i / w)).collect();
        let lum = |v: &[f32]| v.iter().map(|x| ((1.0 - x) * 255.0) as u8).collect::<Vec<u8>>();
        let cx = PageCtx { page: 1, capture_debug: false, settings: s, ink: ink_range(s) };
        let c = ReplacedImageCheck { page: 1, orig_ctm: [50.0, 0.0, 0.0, 50.0, 20.0, 20.0], target_ctm: [50.0, 0.0, 0.0, 50.0, 20.0, 20.0], rotation: 0.0, page_res_x: 600.0, page_res_y: 600.0, resize_factor: 1.0, tiled: false };
        let bg = vec![0f32; w * h];
        let (la, lb) = (lum(&ia), lum(&ib));
        let (sa, sb) = (box_blur(&ia, w, h, NCC_BLUR_RADIUS), box_blur(&ib, w, h, NCC_BLUR_RADIUS));
        let pr = PageRenders { w, h, to_px: &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], ink_nb: &bg, ink_orig: &ia, ink_out: &ib, smooth_orig: &sa, smooth_out: &sb, luma_orig: &la, luma_out: &lb };
        check_image_visual(&cx, &c, &pr)
    }

    fn detail(r: Result<(), ConformanceError>) -> String {
        match r {
            Err(ConformanceError::Failed(f)) => {
                assert_eq!(f.kind, ConformanceFailureKind::Image);
                f.detail
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn visual_check_detects_polarity_shift_and_ink() {
        let s = Settings::default();
        let w = 100usize;
        assert!(visual(|a, x, y| a[y * w + x], &s).is_ok());
        assert!(detail(visual(|a, x, y| if (20..70).contains(&x) && (20..70).contains(&y) { 1.0 - a[y * w + x] } else { 0.0 }, &s)).contains("inverted"));
        // a sharp pattern moved by 3 px no longer matches; a smooth one is found shifted
        assert!(detail(visual(|a, x, y| a[y * w + x.saturating_sub(3)], &s)).contains("match"));
        assert!(detail(visual_with(true, |a, x, y| a[y * w + x.saturating_sub(3)], &s)).contains("shifted"));
        assert!(visual_with(true, |a, x, y| a[y * w + x], &s).is_ok());
        // much lighter everywhere (lost black): the cell bounds catch it
        assert!(detail(visual(|a, x, y| a[y * w + x] * 0.5, &s)).contains("ink"));
        // with holes at 85 % a 15 % lighter black is fine
        let holes = Settings { lighten_solid_blacks: true, black_coverage: 0.85, ..Settings::default() };
        assert!(visual(|a, x, y| a[y * w + x] * 0.85, &holes).is_ok());
        // a mirrored image does not correlate
        assert!(visual(|a, x, y| if (20..70).contains(&x) { a[y * w + (89 - x)] } else { a[y * w + x] }, &s).is_err());
    }

    #[test]
    fn removed_bleed_draw_is_expected() {
        let (mut orig, page, im) = original();
        let strip = orig.add_object(stencil(pattern(false)));
        let content = format!("q 128 0 0 128 100 100 cm /Im0 Do Q q 20 0 0 20 0 0 cm /Strip Do Q {BALLOON}");
        let cid = orig.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let pd = orig.get_dictionary_mut(page).unwrap();
        pd.set("Contents", cid);
        pd.set("Resources", dictionary! { "XObject" => dictionary! { "Im0" => im, "Strip" => strip } });
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(false), "", "", BALLOON);
        let mut plan = ConformancePlan {
            modified_pages: vec![1],
            touched_orig_xobjects: [im, strip].into_iter().collect(),
            touched_out_xobjects: [new_im].into_iter().collect(),
            replaced_images: vec![],
            removed_draws: vec![RemovedDraw { page_id: page, owner_id: None, name_in_owner: "Strip".into(), occurrence: 0 }],
        };
        let ok = verify_modified_pages(&orig, &out, &plan, &Settings::default(), false, &AtomicBool::new(false), &|_, _| {});
        assert_eq!(ok.unwrap(), 1);
        // without declaring the removal the comparison still passes rule 1 (paper got lighter,
        // not darker), so the expected original only matters for strictness; check it runs
        plan.removed_draws.clear();
        assert!(verify_modified_pages(&orig, &out, &plan, &Settings::default(), false, &AtomicBool::new(false), &|_, _| {}).is_ok());
    }

    #[test]
    fn cancel_stops_the_check() {
        let (orig, page, im) = original();
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(false), "", "", BALLOON);
        let plan = ConformancePlan {
            modified_pages: vec![1],
            touched_orig_xobjects: [im].into_iter().collect(),
            touched_out_xobjects: [new_im].into_iter().collect(),
            ..Default::default()
        };
        let r = verify_modified_pages(&orig, &out, &plan, &Settings::default(), false, &AtomicBool::new(true), &|_, _| {});
        assert!(matches!(r, Err(ConformanceError::Cancelled)));
    }

    #[test]
    fn calibration_measures_cmyk_through_icc() {
        let inks = calibrate(0.85).expect("calibration render");
        // 100 K is dark but not RGB black; DeviceGray 0 is black
        assert!(inks[0] > 0.6 && inks[0] <= 1.0, "{inks:?}");
        assert!(inks[2] > 0.98, "{inks:?}");
        assert!(inks[1] < inks[0] && inks[3] < inks[2], "{inks:?}");
        let s = Settings { device_gray: true, rewrite_black: true, mask_black_level: 0.85, ..Settings::default() };
        let r = ink_range(&s);
        assert!(r.lo < 1.0 && r.hi >= 1.0, "{r:?}");
        assert_eq!(ink_range(&Settings::default()).lo, 1.0);
    }

    #[test]
    fn sparse_nearly_white_image_catches_isolated_shift() {
        let (w, h) = (200usize, 200usize);
        let mut ia = vec![0f32; w * h];
        for y in 95..103 {
            for x in 95..103 {
                ia[y * w + x] = 1.0;
            }
        }
        let mut ib = vec![0f32; w * h];
        for y in 95..103 {
            for x in 99..107 {
                ib[y * w + x] = 1.0;
            }
        }
        let bg = vec![0f32; w * h];
        let lum = |v: &[f32]| v.iter().map(|x| ((1.0 - x) * 255.0) as u8).collect::<Vec<u8>>();
        let s = Settings::default();
        let cx = PageCtx { page: 1, capture_debug: false, settings: &s, ink: ink_range(&s) };
        let c = ReplacedImageCheck { page: 1, orig_ctm: [200.0, 0.0, 0.0, 200.0, 0.0, 0.0], target_ctm: [200.0, 0.0, 0.0, 200.0, 0.0, 0.0], rotation: 0.0, page_res_x: 600.0, page_res_y: 600.0, resize_factor: 1.0, tiled: false };
        let (la, lb) = (lum(&ia), lum(&ib));
        let (sa, sb) = (box_blur(&ia, w, h, NCC_BLUR_RADIUS), box_blur(&ib, w, h, NCC_BLUR_RADIUS));
        let pr = PageRenders { w, h, to_px: &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], ink_nb: &bg, ink_orig: &ia, ink_out: &ib, smooth_orig: &sa, smooth_out: &sb, luma_orig: &la, luma_out: &lb };
        assert!(matches!(check_image_visual(&cx, &c, &pr), Err(ConformanceError::Failed(f)) if f.kind == ConformanceFailureKind::Image));
    }
}
