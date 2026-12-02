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
//!      (text covered or moved); solid ink must not turn into paper (checked after 2B). Suspect white-paper pixels are rendered again at 1200 dpi
//!      without image interpolation: only real ink on paper fails, not a greyed edge pixel.
//! 2. **Image** — every resampled image keeps its place and stays readable in its page:
//!    - 2A: page-space centre and size of the new placement match the original one;
//!    - 2B: the page renders, reduced by area averaging to about 72 dpi over the bitmap, must
//!      correlate (no inversion, mirror, rotation, garbage, shift by whole cells), keep the
//!      ink the black settings allow overall and per zone, not lose or gain ink entirely on
//!      a patch (covered, cut), and keep the colour of coloured masks.
//!
//! 3. **Removals** — pages with images removed as outside the trim box: inside the trim box the
//!    original renders the same with and without them (nothing printed goes with a strip).
//!
//! Every page JBJ changed is verified, also those changed only in colour (K value, DeviceGray)
//! and removals inside shared forms (the expected original copies the form for that use).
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
// ── check 2B: page renders reduced by area averaging (screentones and dithering average
//    out; shapes, polarity, colour and coverage stay) ──
/// Cell side in base render pixels: 2 px at 144 dpi = 72 dpi.
const GRID_CELL_PX: usize = 2;
/// Cells on the long side of the bitmap: at least (small images use 1 px cells)…
const GRID_MIN: usize = 64;
/// …and at most (full pages use larger cells).
const GRID_MAX: usize = 512;
/// Standard deviation of the ink grid under which an image is "flat" (no correlation).
const FLAT_STD: f64 = 0.03;
/// Least correlation of the reduced ink, normal settings / strong changes (holes, black lift,
/// big reductions). Calibration: 2 real books × 9 setting combinations (3006 images), then the
/// labelled corpus of 10 books (`tests/real_corpus.rs`): lowest legitimate value 0.995 with
/// normal settings (K 85 % + DeviceGray included), 0.926 with blue-noise holes at 50 %;
/// broken resamples 0.27–0.82.
const NCC_MIN: f64 = 0.95;
const NCC_MIN_STRONG: f64 = 0.85;
/// Whole-cell offsets tried, and the gain over "in place" that means the draw moved.
const SHIFT_CELLS: i32 = 3;
const SHIFT_GAIN: f64 = 0.02;
/// Overall ink of the bitmap: tolerance outside the band the settings allow.
const INK_TOL_GLOBAL: f32 = 0.04;
/// Zones (8×8 over the bitmap): one zone this far outside the band fails… (calibration:
/// worst legitimate zone 0.017)
const ZONE_TOL_ONE: f32 = 0.15;
/// …or two neighbouring zones this far.
const ZONE_TOL_PAIR: f32 = 0.10;
/// Blurred cells with at least this ink in the original that drop under `CELL_EMPTY` (or the
/// reverse) count as vanished / appeared; failing from this many cells or this fraction.
const CELL_INKED: f32 = 0.30;
const CELL_EMPTY: f32 = 0.03;
const CELLS_CHANGED_MIN: usize = 16;
const CELLS_CHANGED_FRACTION: f64 = 0.005;
/// Local patches: radius (cells) of the mean taken of the signed distance from the band.
/// 1 (a 3×3 mean): a fine screen aliasing in the 144 dpi render leaves 2.9 mm² without it
/// (HunterXHunter 10 p. 59), 0.7 mm² with it; radius 2 also hid every 4-px content shift of
/// the corpus (5 of 13 caught with radius 1).
const PATCH_SMOOTH: usize = 1;
/// Local patches: a blurred cell this far outside the band the settings allow…
const PATCH_CELL_TOL: f32 = 0.05;
/// …in a connected patch larger than this on paper (mm², about a 1.4 mm square) fails.
/// (Absolute ink of the page.)
/// Calibration on 10 real books (60 legitimate runs: printers, algorithms, holes, K,
/// DeviceGray): largest patch 0.0 mm²; injected faults 6–1085 mm² (a 1 cm² patch of artwork
/// gone on a mid-tone screen, a black stencil blanked under a spot-colour copy of itself).
/// Whole books (10, 2034 images at 1200 dpi): largest legitimate patch 0.7 mm². The check also
/// found Copydot's white right-edge tail (31 mm², 1322_350851 p. 26), fixed in the resampler.
const PATCH_MAX_MM2: f64 = 2.0;
/// Colour cells: chroma of the original (0…1), background chroma under which it counts as
/// neutral, least ink of the bitmap there, largest hue shift, least cells to judge.
const COLOUR_MIN_CHROMA: f32 = 0.15;
const COLOUR_NEUTRAL_BG: f32 = 0.05;
const COLOUR_MIN_INK: f32 = 0.15;
const COLOUR_MAX_HUE_SHIFT: f32 = 45.0;
const COLOUR_MIN_CELLS: usize = 4;
/// Resolution of the close look at suspect white-paper pixels (check 1B).
const ZOOM_DPI: f32 = 1200.0;
/// Suspect pixels are grouped in tiles of this many base pixels…
const ZOOM_TILE: usize = 48;
/// …each looked at with this margin (base pixels).
const ZOOM_PAD: usize = 3;
/// Above this many base pixels to look at, the darkening is wide: a failure without zooming.
const ZOOM_MAX_BASE_PX: usize = 60_000;
/// Device pixels a resampled edge may move without counting as ink on paper.
const PAPER_MARGIN_DEVICE_PX: usize = 2;
/// Ink on white paper that fails: 16 device pixels (a 4×4 dot, or a hairline 0.34 mm long at 1200 dpi).
const LEAK_MIN_DEVICE_PX: usize = 16;
/// Check 1B, ink that vanishes: a 5×5 neighbourhood of the expected page this dark (luma)…
const INK_CORE_MAX: u8 = 100;
/// …turning this light in the output is looked at closer.
const INK_LOST_MIN: u8 = 245;
/// Blue-noise holes open white device pixels in solid blacks on purpose: a lost patch must
/// exceed the holes the coverage allows by this fraction of the solid area.
const HOLES_MARGIN: f64 = 0.25;
/// Removal check: the trim box shrunk by this (pt, the scan's tolerance on the trim edge)…
const TRIM_MARGIN_PT: f64 = 1.5;
/// …must render the same with and without the removed draws: a pixel differs by more than
/// this (luma), and this many of them fail.
const REMOVED_DIFF: u8 = 48;
const REMOVED_MIN_PX: usize = 16;

// ── presence check (always on when the conformance check is off) ──
// Not a quality check: is every resampled image in the output, in its place, readable and not
// hidden? Renders at 72 dpi; thresholds far from what resampling and the black settings do.
/// Render scale of the presence check (1 = 72 dpi).
const PRESENCE_SCALE: f32 = 1.0;
/// Correlation below which the image is not the original one (damaged, misplaced, other pixels).
const PRESENCE_NCC_MIN: f64 = 0.5;
/// Inked cells (one 72 dpi pixel ≈ 0.35 mm) that may lose all their ink before a part of the
/// image counts as covered or missing: at least this many, and this share of the inked cells.
const PRESENCE_LOST_MIN: usize = 16;
const PRESENCE_LOST_FRACTION: f64 = 0.05;
/// Mean change (absolute ink) below which the original image shows nothing on its page.
const PRESENCE_FLAT_INK: f64 = 0.02;
/// Mean change an image that showed nothing may make in the output.
const PRESENCE_APPEAR: f64 = 0.05;
/// Least contrast a zone must hold (summed over its cells) to be judged.
const PRESENCE_ZONE_MIN_SIGNAL: f64 = 1.0;
/// Below this visibility of the output, and when the output keeps less than
/// [`PRESENCE_SHAPE_MIN_RATIO`] of the original's, the shape is not compared (too few grey levels).
const PRESENCE_SHAPE_MIN_VIS: f64 = 0.04;
const PRESENCE_SHAPE_MIN_RATIO: f64 = 0.25;
/// Share of its original visibility (times the least the settings allow) a zone must keep: a part
/// missing or covered keeps next to nothing, a change of tone keeps much more.
const PRESENCE_ZONE_KEEP: f64 = 0.25;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConformanceFailureKind {
    /// Texts, balloons, clipping paths or other non-bitmap graphics changed.
    Overlay,
    /// A resampled image moved, changed size, polarity or look.
    Image,
    /// An image removed as outside the trim box had ink inside it.
    Removal,
    /// Presence check: a resampled image is missing, covered, damaged or out of place.
    Presence,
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
    /// 1-based page number and page object.
    pub page: u32,
    pub page_id: ObjectId,
    /// Form XObject drawing it (`None` = the page content).
    pub owner_id: Option<ObjectId>,
    pub name_in_owner: String,
    pub occurrence: u32,
    /// The forms from the page down to the owner (empty: drawn by the page, or `owner_id` is
    /// edited for every invocation).
    pub path: Vec<FormStep>,
}

/// One form invocation on the way from a page to a removed draw.
#[derive(Clone, Debug, PartialEq)]
pub struct FormStep {
    /// Name and occurrence of the `Do` in the parent stream.
    pub name_in_parent: String,
    pub occurrence: u32,
    pub form_id: ObjectId,
    /// The job split this form into variants: the removal holds for this invocation only, so
    /// the expected original edits a copy drawn by this invocation alone.
    pub cloned: bool,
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
    /// The original image XObject of each entry of `replaced_images` (same order; may be
    /// shorter, e.g. in tests: then no draw is isolated).
    pub replaced_orig_xobjects: Vec<Option<ObjectId>>,
    /// Output image XObjects that replace each original one (ids of `out_doc`).
    pub out_xobjects_of: HashMap<ObjectId, HashSet<ObjectId>>,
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

/// A copy of `doc` holding only what the pages in `keep` need: the page tree with every page
/// (the others as empty stubs, so page numbers stay), the objects the kept pages reach, the
/// catalog's optional-content settings. Object numbers are those of `doc`. Only the kept
/// pages' objects are copied: building one block costs what the block holds, not the book.
fn page_subset(doc: &Document, keep: &HashSet<u32>) -> Document {
    let pages = doc.get_pages();
    let stubs: HashSet<ObjectId> = pages.iter().filter(|(n, _)| !keep.contains(n)).map(|(_, id)| *id).collect();
    let mut out = Document::with_version(doc.version.clone());
    out.max_id = doc.max_id;
    let root = doc.trailer.get(b"Root").ok().and_then(|o| o.as_reference().ok());
    out.trailer.set("Size", i64::from(doc.max_id) + 1);
    let mut stack: Vec<ObjectId> = Vec::new();
    if let Some(root) = root {
        out.trailer.set("Root", root);
        if let Ok(cat) = doc.get_dictionary(root) {
            let mut c = lopdf::Dictionary::new();
            c.set("Type", "Catalog");
            for key in [&b"Pages"[..], b"OCProperties"] {
                if let Ok(v) = cat.get(key) {
                    c.set(key, v.clone());
                    collect_refs(v, &mut stack);
                }
            }
            out.objects.insert(root, Object::Dictionary(c));
        }
    }
    let mut seen: HashSet<ObjectId> = root.into_iter().collect();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Ok(obj) = doc.get_object(id) else { continue };
        if stubs.contains(&id) {
            // a page not in the block: kept in the tree, without what it draws
            let mut d = obj.as_dict().cloned().unwrap_or_default();
            for key in [&b"Contents"[..], b"Annots", b"Thumb", b"PieceInfo", b"B", b"StructParents"] {
                d.remove(key);
            }
            d.set("Resources", Object::Dictionary(lopdf::Dictionary::new()));
            if let Ok(parent) = d.get(b"Parent") {
                collect_refs(parent, &mut stack);
            }
            out.objects.insert(id, Object::Dictionary(d));
            continue;
        }
        collect_refs(obj, &mut stack);
        out.objects.insert(id, obj.clone());
    }
    out
}

/// Pushes every indirect reference found in `o` (stream dictionaries included).
fn collect_refs(o: &Object, stack: &mut Vec<ObjectId>) {
    match o {
        Object::Reference(id) => stack.push(*id),
        Object::Array(a) => a.iter().for_each(|x| collect_refs(x, stack)),
        Object::Dictionary(d) => d.iter().for_each(|(_, v)| collect_refs(v, stack)),
        Object::Stream(st) => st.dict.iter().for_each(|(_, v)| collect_refs(v, stack)),
        _ => {}
    }
}

/// Pages verified together: their documents are built, rendered and freed before the next block.
const VERIFY_BLOCK_PAGES: usize = 8;

/// Edits of one owner of the expected original: fallback page, edits, new XObject names.
type OwnerEdits = (ObjectId, Vec<Edit>, Vec<(String, ObjectId)>);

fn owner_edits<'a>(order: &mut Vec<OwnerRef>, changes: &'a mut HashMap<OwnerRef, OwnerEdits>, owner: OwnerRef, page_id: ObjectId) -> &'a mut OwnerEdits {
    if !changes.contains_key(&owner) {
        order.push(owner);
    }
    changes.entry(owner).or_insert_with(|| (page_id, Vec::new(), Vec::new()))
}

/// The original with the intentional removals (bleed strips) already applied. A removal inside
/// a form the job split into variants applies to one invocation only: the forms on its path
/// that were split are copied for that invocation (the parent draws the copy), the others are
/// edited in place as the job did.
fn expected_original(mut doc: Document, removed: &[RemovedDraw]) -> Result<Document, String> {
    // owner → (page whose resources a form without its own falls back to, edits, new names)
    let mut order: Vec<OwnerRef> = Vec::new();
    let mut changes: HashMap<OwnerRef, OwnerEdits> = HashMap::new();
    let mut seen: HashSet<(OwnerRef, String, u32)> = HashSet::new();
    let mut copies: HashMap<(OwnerRef, String, u32), ObjectId> = HashMap::new();
    for r in removed {
        let mut owner = match (r.path.is_empty(), r.owner_id) {
            (true, Some(f)) => OwnerRef::Form(f),
            _ => OwnerRef::Page(r.page_id),
        };
        for step in &r.path {
            if !step.cloned {
                owner = OwnerRef::Form(step.form_id);
                continue;
            }
            let key = (owner, step.name_in_parent.clone(), step.occurrence);
            let copy = match copies.get(&key) {
                Some(&c) => c,
                None => {
                    let st = doc.get_object(step.form_id).and_then(|o| o.as_stream()).map_err(|e| format!("expected original: form {:?}: {e}", step.form_id))?.clone();
                    let c = doc.add_object(st);
                    let new_name = format!("JBJExpected{}", copies.len() + 1);
                    let ch = owner_edits(&mut order, &mut changes, owner, r.page_id);
                    ch.1.push(Edit { name: step.name_in_parent.clone(), occurrence: step.occurrence, kind: EditKind::SwapName { new_name: new_name.clone() } });
                    ch.2.push((new_name, c));
                    copies.insert(key, c);
                    c
                }
            };
            owner = OwnerRef::Form(copy);
        }
        if seen.insert((owner, r.name_in_owner.clone(), r.occurrence)) {
            owner_edits(&mut order, &mut changes, owner, r.page_id).1.push(Edit { name: r.name_in_owner.clone(), occurrence: r.occurrence, kind: EditKind::Remove });
        }
    }
    let mut cache = write::DrawCache::default();
    for owner in order {
        let Some((page_id, edits, refs)) = changes.remove(&owner) else { continue };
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
            new_xobject_refs: refs,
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
    page_scale_at(page, RENDER_SCALE)
}

/// [`page_scale`] for a base scale other than [`RENDER_SCALE`] (same pixel and size caps).
fn page_scale_at(page: &Page<'_>, base: f32) -> f32 {
    let (w, h) = page.render_dimensions();
    let (w, h) = (f64::from(w.max(1.0)), f64::from(h.max(1.0)));
    let s = f64::from(base);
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

/// A region of the base render (`base_scale`) rendered again `factor` times finer, images
/// sampled without interpolation: what a high-resolution device would put on paper there.
/// Returns (width, height, luma).
fn render_crop(pdf: &Pdf, page_num: u32, base_scale: f32, r: Region, factor: f64) -> Result<(usize, usize, Vec<u8>), String> {
    use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
    let pages = pdf.pages();
    let page = pages.get(page_num as usize - 1).ok_or_else(|| format!("page {page_num} missing in the render"))?;
    let (w, h) = (((r.w() as f64) * factor).ceil() as usize, ((r.h() as f64) * factor).ceil() as usize);
    if w == 0 || h == 0 || w > 60_000 || h > 60_000 {
        return Err(format!("zoom region {w}×{h} px out of range"));
    }
    let s = f64::from(base_scale) * factor;
    let transform = hayro::kurbo::Affine::translate((-(r.x0 as f64) * factor, -(r.y0 as f64) * factor))
        * hayro::kurbo::Affine::scale(s)
        * page.initial_transform(true).to_kurbo();
    let cache = RenderCache::new();
    let mut ctx = RenderContext::new(w as u16, h as u16);
    hayro::render_into(page, &cache, &InterpreterSettings::default(), &RenderSettings::default(), &mut ctx, transform);
    ctx.flush();
    let mut pix = Pixmap::new(ctx.width(), ctx.height());
    ctx.render_with(
        &mut pix,
        &mut Resources::default(),
        RasterizerSettings { target_init: TargetInit::Clear(hayro::vello_cpu::color::palette::css::WHITE), ..Default::default() },
    );
    let luma = pix.data_as_u8_slice().as_chunks::<4>().0.iter().map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114 + 500) / 1000) as u8).collect();
    Ok((w, h, luma))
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

/// Copies `obj` from `src` into `dst`, following references (streams become new indirect
/// objects of `dst`), up to a small depth.
fn copy_into(src: &Document, obj: &Object, dst: &mut Document, depth: u8) -> Object {
    let o = match obj {
        Object::Reference(id) => match src.get_object(*id) {
            Ok(o) => o,
            Err(_) => return Object::Null,
        },
        o => o,
    };
    if depth > 12 {
        return Object::Null;
    }
    match o {
        Object::Array(a) => Object::Array(a.iter().map(|x| copy_into(src, x, dst, depth + 1)).collect()),
        Object::Dictionary(d) => {
            let mut out = lopdf::Dictionary::new();
            for (k, v) in d.iter() {
                out.set(k.clone(), copy_into(src, v, dst, depth + 1));
            }
            Object::Dictionary(out)
        }
        Object::Stream(st) => {
            let mut dict = lopdf::Dictionary::new();
            for (k, v) in st.dict.iter() {
                dict.set(k.clone(), copy_into(src, v, dst, depth + 1));
            }
            let id = dst.add_object(Stream::new(dict, st.content.clone()).with_compression(false));
            Object::Reference(id)
        }
        other => other.clone(),
    }
}

/// True when a `/Separation /Black` colour space prints its tints as tints: its alternate,
/// drawn by hayro, follows the same curve as `0 0 0 t k` or `1−t g` (within 0.08 of the full
/// tint). Some layout programs export 1-bit art with a threshold instead (`t ≤ 0.5 → no ink,
/// else 100 K`): any flow that uses the alternate (proofs, RIPs converting to composite) would
/// print a K value below 50 % as nothing and above it as solid black. Changing the tint of
/// such a black is not safe. Results are cached per colour space.
pub fn separation_black_follows_tint(doc: &Document, sep: &Object) -> bool {
    use std::sync::OnceLock;
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let mut probe = Document::with_version("1.4");
    let cs = copy_into(doc, sep, &mut probe, 0);
    let key = format!("{cs:?}|{:?}", probe.objects.values().collect::<Vec<_>>());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&v) = cache.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
        return v;
    }
    const TINTS: [f64; 5] = [0.1, 0.3, 0.5, 0.7, 1.0];
    let mut content = String::new();
    for (i, t) in TINTS.iter().enumerate() {
        let x = i as f64 * 20.0;
        content.push_str(&format!("/CS0 cs {t:.3} scn {x} 0 20 20 re f 0 0 0 {t:.3} k {x} 20 20 20 re f {:.3} g {x} 40 20 20 re f ", 1.0 - t));
    }
    let cid = probe.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let pages_id = probe.new_object_id();
    let page_id = probe.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages_id, "Contents" => cid,
        "MediaBox" => vec![0.into(), 0.into(), (20 * TINTS.len() as i64).into(), 60.into()],
        "Resources" => dictionary! { "ColorSpace" => dictionary! { "CS0" => cs } },
    });
    probe.objects.insert(pages_id, Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1 }));
    let catalog = probe.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    probe.trailer.set("Root", catalog);
    let result = (|| {
        let pdf = open_pdf(owned_doc_to_pdf_bytes(probe).ok()?).ok()?;
        let r = render_page(&pdf, 1, Some(1.0)).ok()?;
        let l = r.luma();
        // rows from the top: gray (y 40–60) at 10, K (20–40) at 30, separation (0–20) at 50
        let ink = |i: usize, row: usize| 1.0 - f64::from(l[row * r.w + i * 20 + 10]) / 255.0;
        let series = |row: usize| TINTS.iter().enumerate().map(|(i, _)| ink(i, row)).collect::<Vec<f64>>();
        let (sep, k, g) = (series(50), series(30), series(10));
        let norm = |v: &[f64]| -> Option<Vec<f64>> { let full = *v.last()?; (full > 0.05).then(|| v.iter().map(|x| x / full).collect()) };
        let (sep, k, g) = (norm(&sep)?, norm(&k)?, norm(&g)?);
        let follows = |refc: &[f64]| sep.iter().zip(refc).all(|(a, b)| (a - b).abs() <= 0.08);
        Some(follows(&k) || follows(&g))
    })()
    .unwrap_or(false);
    cache.lock().unwrap_or_else(|p| p.into_inner()).insert(key, result);
    result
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

/// What a close look at a region found, in device pixels.
#[derive(Clone, Copy, Debug, Default)]
struct ZoomCounts {
    /// Dark in the output where the expected page is white paper.
    ink_on_paper: usize,
    /// White in the output inside the solid ink of the expected page, and that solid ink.
    paper_on_ink: usize,
    ink_core: usize,
}

/// Check 1B on the full renders. `a` = original without bitmaps, `e` = expected original,
/// `o` = processed (lumas). `zoom` re-renders a region at device resolution and returns how
/// many device pixels of ink land on paper that is white in the expected original.
#[allow(clippy::too_many_arguments)]
fn check_overlay(
    cx: &PageCtx<'_>,
    a: &[u8],
    e: &[u8],
    o: &[u8],
    w: usize,
    h: usize,
    boxes: &[Region],
    zoom: &dyn Fn(Region) -> Result<ZoomCounts, ConformanceError>,
) -> Result<(), ConformanceError> {
    // 1) white paper (5×5 neighbourhood) must not get dark. At 144 dpi with interpolated images
    //    an edge pixel can grey a little without any ink on paper (page 116 of a real book: a
    //    DeviceGray image edge, 253 → 239): every suspect area is rendered again at device
    //    resolution, images not interpolated, and only real ink on white paper fails.
    let e_min = box_filter(e, w, h, 2, false);
    let mut suspects: BTreeMap<(usize, usize), Region> = BTreeMap::new();
    let mut darkened = 0usize;
    for i in 0..e.len() {
        if e_min[i] >= 253 && o[i] < 240 {
            darkened += 1;
            let (x, y) = (i % w, i / w);
            let r = suspects.entry((x / ZOOM_TILE, y / ZOOM_TILE)).or_insert(Region { x0: x, y0: y, x1: x + 1, y1: y + 1 });
            r.x0 = r.x0.min(x);
            r.y0 = r.y0.min(y);
            r.x1 = r.x1.max(x + 1);
            r.y1 = r.y1.max(y + 1);
        }
    }
    if !suspects.is_empty() {
        let area: usize = suspects.values().map(|r| (r.w() + 2 * ZOOM_PAD) * (r.h() + 2 * ZOOM_PAD)).sum();
        // a wide darkening is not an edge effect: no need to look closer
        let mut leak: Option<(usize, usize, usize)> = None;
        if area > ZOOM_MAX_BASE_PX {
            let r = suspects.values().next().copied().unwrap_or(Region { x0: 0, y0: 0, x1: 1, y1: 1 });
            leak = Some((darkened, r.x0, r.y0));
        } else {
            for r in suspects.values() {
                let padded = Region { x0: r.x0.saturating_sub(ZOOM_PAD), y0: r.y0.saturating_sub(ZOOM_PAD), x1: (r.x1 + ZOOM_PAD).min(w), y1: (r.y1 + ZOOM_PAD).min(h) };
                let n = zoom(padded)?.ink_on_paper;
                if n >= LEAK_MIN_DEVICE_PX {
                    leak = Some((n, r.x0, r.y0));
                    break;
                }
            }
        }
        if let Some((n, x, y)) = leak {
            return Err(cx.fail(
                ConformanceFailureKind::Overlay,
                format!("a bitmap darkens white paper (balloon / outside its clip): {n} device px of ink, near px ({x}, {y})"),
                || debug_triple(e, o, w, h),
            ));
        }
    }

    // 2) dark non-bitmap artwork (text, borders) away from any bitmap must stay as it was.
    //    "Near a bitmap": where a bitmap changes the page, and anywhere inside the box of a
    //    replaced one, even where it looks the same as what it covers (a black stencil over a
    //    black block: its blue-noise holes or its K value legitimately lighten that area,
    //    which check 2B judges)
    let mut bitmap_influence: Vec<u8> = a.iter().zip(e).map(|(x, y)| if x.abs_diff(*y) > 4 { 255 } else { 0 }).collect();
    for r in boxes {
        for y in r.y0.min(h)..r.y1.min(h) {
            bitmap_influence[y * w + r.x0.min(w)..y * w + r.x1.min(w)].fill(255);
        }
    }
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

/// Check 1B, the reverse of the darkening: solid ink of the expected page must not turn into
/// white paper (a bitmap gone, cut or covered by a white box, a removal nobody declared). Run
/// after 2B, which names image faults more precisely; checked closer like the darkening, the
/// blue-noise holes being white on purpose up to what the coverage allows.
fn check_ink_lost(cx: &PageCtx<'_>, e: &[u8], o: &[u8], w: usize, h: usize, zoom: &dyn Fn(Region) -> Result<ZoomCounts, ConformanceError>) -> Result<(), ConformanceError> {
    let e_max = box_filter(e, w, h, 2, true);
    let mut lost_tiles: BTreeMap<(usize, usize), Region> = BTreeMap::new();
    let mut lost = 0usize;
    for i in 0..e.len() {
        if e_max[i] <= INK_CORE_MAX && o[i] >= INK_LOST_MIN {
            lost += 1;
            let (x, y) = (i % w, i / w);
            let r = lost_tiles.entry((x / ZOOM_TILE, y / ZOOM_TILE)).or_insert(Region { x0: x, y0: y, x1: x + 1, y1: y + 1 });
            r.x0 = r.x0.min(x);
            r.y0 = r.y0.min(y);
            r.x1 = r.x1.max(x + 1);
            r.y1 = r.y1.max(y + 1);
        }
    }
    if !lost_tiles.is_empty() {
        let holes = if cx.settings.lighten_solid_blacks { 1.0 - cx.settings.black_coverage.clamp(0.0, 1.0) } else { 0.0 };
        let allowed = if holes > 0.0 { holes + HOLES_MARGIN } else { 0.0 };
        let area: usize = lost_tiles.values().map(|r| (r.w() + 2 * ZOOM_PAD) * (r.h() + 2 * ZOOM_PAD)).sum();
        let mut gone: Option<(usize, usize, usize)> = None;
        if area > ZOOM_MAX_BASE_PX && allowed == 0.0 {
            let r = lost_tiles.values().next().copied().unwrap_or(Region { x0: 0, y0: 0, x1: 1, y1: 1 });
            gone = Some((lost, r.x0, r.y0));
        } else if allowed < 1.0 {
            for r in lost_tiles.values() {
                let padded = Region { x0: r.x0.saturating_sub(ZOOM_PAD), y0: r.y0.saturating_sub(ZOOM_PAD), x1: (r.x1 + ZOOM_PAD).min(w), y1: (r.y1 + ZOOM_PAD).min(h) };
                let z = zoom(padded)?;
                if z.paper_on_ink >= LEAK_MIN_DEVICE_PX && z.paper_on_ink as f64 > allowed * z.ink_core as f64 {
                    gone = Some((z.paper_on_ink, r.x0, r.y0));
                    break;
                }
            }
        }
        if let Some((n, x, y)) = gone {
            return Err(cx.fail(
                ConformanceFailureKind::Overlay,
                format!("solid ink turned into white paper (a bitmap gone, cut or covered): {n} px, near px ({x}, {y})"),
                || debug_triple(e, o, w, h),
            ));
        }
    }
    Ok(())
}

/// Device pixels dark in `o` where `e` is white paper, the paper shrunk by
/// [`PAPER_MARGIN_DEVICE_PX`] (resampled edges may move by a device pixel or two).
fn ink_on_paper(e: &[u8], o: &[u8], w: usize, h: usize) -> usize {
    let paper = box_filter(e, w, h, PAPER_MARGIN_DEVICE_PX, false);
    paper.iter().zip(o).filter(|&(&p, &v)| p >= 250 && v < 128).count()
}

/// Device pixels white in `o` inside the solid ink of `e` (ink shrunk by
/// [`PAPER_MARGIN_DEVICE_PX`]), and how many pixels that solid ink has.
fn paper_on_ink(e: &[u8], o: &[u8], w: usize, h: usize) -> (usize, usize) {
    let ink = box_filter(e, w, h, PAPER_MARGIN_DEVICE_PX, true);
    let (mut lost, mut core) = (0usize, 0usize);
    for (&i, &v) in ink.iter().zip(o) {
        if i < 128 {
            core += 1;
            if v >= 250 {
                lost += 1;
            }
        }
    }
    (lost, core)
}

/// Removal check: inside the trim box (shrunk by [`TRIM_MARGIN_PT`]), the original and the
/// expected original (removals applied) must render the same: what is removed as "outside the
/// trim box" may not take printed ink with it.
fn check_removals(cx: &PageCtx<'_>, t: &[u8], e: &[u8], w: usize, h: usize, to_px: &[f64; 6], trim: &Rect) -> Result<(), ConformanceError> {
    let inner = Rect::from_corners(trim.min_x + TRIM_MARGIN_PT, trim.min_y + TRIM_MARGIN_PT, trim.max_x - TRIM_MARGIN_PT, trim.max_y - TRIM_MARGIN_PT);
    if inner.width() <= 0.0 || inner.height() <= 0.0 {
        return Ok(());
    }
    let (fx0, fy0, fx1, fy1) = rect_to_px(to_px, &inner);
    let (x0, y0) = (fx0.ceil().clamp(0.0, w as f64) as usize, fy0.ceil().clamp(0.0, h as f64) as usize);
    let (x1, y1) = (fx1.floor().clamp(0.0, w as f64) as usize, fy1.floor().clamp(0.0, h as f64) as usize);
    let mut n = 0usize;
    let mut first = None;
    for y in y0..y1 {
        for x in x0..x1 {
            let i = y * w + x;
            if t[i].abs_diff(e[i]) > REMOVED_DIFF {
                n += 1;
                first.get_or_insert((x, y));
            }
        }
    }
    if n >= REMOVED_MIN_PX {
        let (x, y) = first.unwrap_or((0, 0));
        return Err(cx.fail(
            ConformanceFailureKind::Removal,
            format!("an image removed as outside the trim box had ink inside it: {n} px, first at px ({x}, {y})"),
            || debug_triple(t, e, w, h),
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
/// Zero-offset normalized cross-correlation of two equal-size grids; `None` when either is flat.
fn grid_ncc(a: &[f32], b: &[f32]) -> Option<f64> {
    let n = a.len() as f64;
    if n < 2.0 {
        return None;
    }
    let (ma, mb) = (a.iter().map(|&v| f64::from(v)).sum::<f64>() / n, b.iter().map(|&v| f64::from(v)).sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0f64, 0f64, 0f64);
    for (&x, &y) in a.iter().zip(b) {
        let (dx, dy) = (f64::from(x) - ma, f64::from(y) - mb);
        sab += dx * dy;
        saa += dx * dx;
        sbb += dy * dy;
    }
    if saa / n <= FLAT_STD * FLAT_STD || sbb / n <= FLAT_STD * FLAT_STD {
        return None;
    }
    Some(sab / (saa * sbb).sqrt())
}

/// [`grid_ncc`] without the flatness guard (only a grid without any variation has none).
fn grid_ncc_raw(a: &[f32], b: &[f32]) -> Option<f64> {
    let n = a.len() as f64;
    if n < 2.0 {
        return None;
    }
    let (ma, mb) = (a.iter().map(|&v| f64::from(v)).sum::<f64>() / n, b.iter().map(|&v| f64::from(v)).sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0f64, 0f64, 0f64);
    for (&x, &y) in a.iter().zip(b) {
        let (dx, dy) = (f64::from(x) - ma, f64::from(y) - mb);
        sab += dx * dy;
        saa += dx * dx;
        sbb += dy * dy;
    }
    (saa > 1e-12 && sbb > 1e-12).then(|| sab / (saa * sbb).sqrt())
}

/// The best whole-cell offset (±[`SHIFT_CELLS`], not 0) of `b` against `a` and its correlation.
fn best_offset(a: &[f32], b: &[f32], gw: usize, gh: usize) -> Option<(i32, i32, f64)> {
    let k = SHIFT_CELLS;
    if gw <= 2 * k as usize + 2 || gh <= 2 * k as usize + 2 {
        return None;
    }
    let (iw, ih) = (gw - 2 * k as usize, gh - 2 * k as usize);
    let inner = |g: &[f32], dx: i32, dy: i32| -> Vec<f32> {
        let mut v = Vec::with_capacity(iw * ih);
        for y in 0..ih {
            let sy = (y as i32 + k + dy) as usize;
            for x in 0..iw {
                v.push(g[sy * gw + (x as i32 + k + dx) as usize]);
            }
        }
        v
    };
    let base = inner(a, 0, 0);
    let mut best: Option<(i32, i32, f64)> = None;
    for dy in -k..=k {
        for dx in -k..=k {
            if dx == 0 && dy == 0 {
                continue;
            }
            if let Some(v) = grid_ncc(&base, &inner(b, dx, dy)) {
                if best.is_none_or(|b| v > b.2) {
                    best = Some((dx, dy, v));
                }
            }
        }
    }
    best
}

fn grid_std(a: &[f32]) -> f64 {
    let n = a.len().max(1) as f64;
    let m = a.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    (a.iter().map(|&v| (f64::from(v) - m).powi(2)).sum::<f64>() / n).sqrt()
}

/// Chroma (max − min of R, G, B, 0…1) and hue (degrees) of an average colour.
fn chroma_hue(rgb: [f32; 3]) -> (f32, f32) {
    let [r, g, b] = rgb;
    let (mx, mn) = (r.max(g).max(b), r.min(g).min(b));
    let c = mx - mn;
    if c <= 1e-6 {
        return (0.0, 0.0);
    }
    let h = if mx == r {
        ((g - b) / c).rem_euclid(6.0)
    } else if mx == g {
        (b - r) / c + 2.0
    } else {
        (r - g) / c + 4.0
    };
    (c, h * 60.0)
}

fn hue_distance(a: f32, b: f32) -> f32 {
    let d = (a - b).abs() % 360.0;
    d.min(360.0 - d)
}

/// What check 2B measured on one replaced draw (logged for every image; thresholds are
/// calibrated on these numbers).
#[derive(Clone, Debug, Default)]
pub struct ImageMetrics {
    pub page: u32,
    /// Grid used (columns × rows) and the cell side in base render pixels.
    pub grid: (usize, usize, usize),
    /// Correlation of the bitmap's ink on the reduced grid (`None` when the original is flat).
    pub ncc: Option<f64>,
    /// Mean ink added by the bitmap (over the page without bitmaps), original and output.
    pub ink_orig: f64,
    pub ink_out: f64,
    /// Worst distance of a zone (8×8 over the box) outside the band the settings allow.
    pub worst_zone: f64,
    /// Colour cells (coloured bitmap ink over a neutral background) and how many lost their colour.
    pub colour_cells: usize,
    pub colour_lost: usize,
    /// Cells (blurred grid) whose ink vanished entirely / appeared on empty paper.
    pub cells_lost: usize,
    pub cells_gained: usize,
    /// Mean absolute ink difference on the grid, in % (for the log only).
    pub diff_pct: f64,
    /// Largest connected patch of cells (blurred grid) whose ink is outside what the settings
    /// allow by more than [`PATCH_CELL_TOL`], in cells and in mm² on paper.
    pub patch_cells: usize,
    pub patch_mm2: f64,
    /// Mean and peak smoothed distance from the band over that patch.
    pub patch_mean: f64,
    pub patch_peak: f64,
    /// Presence check: the original image shows nothing in the renders while the output does
    /// (a blank image printed, or a rasterizer limit on the original): not verifiable.
    pub unverified: bool,
}

impl std::fmt::Display for ImageMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ncc = self.ncc.map_or("—".to_string(), |v| format!("{v:.3}"));
        write!(
            f,
            "page {} grid {}×{} (cell {} px): NCC {ncc}, ink {:.3} → {:.3}, worst zone {:.3}, cells lost {} gained {}, colour lost {}/{}, diff {:.1} %, patch {} cells ({:.1} mm², mean {:.3} peak {:.3})",
            self.page, self.grid.0, self.grid.1, self.grid.2, self.ink_orig, self.ink_out, self.worst_zone, self.cells_lost, self.cells_gained, self.colour_lost, self.colour_cells, self.diff_pct, self.patch_cells, self.patch_mm2, self.patch_mean, self.patch_peak
        )
    }
}

/// The full renders of one page used by check 2B (RGBA).
struct PageRenders<'a> {
    w: usize,
    h: usize,
    /// PDF user space → pixel.
    to_px: &'a [f64; 6],
    /// Page without the bitmaps (`orig_nb`), expected original, output.
    nb: &'a [u8],
    orig: &'a [u8],
    out: &'a [u8],
    /// Lumas, for the debug images.
    luma_orig: &'a [u8],
    luma_out: &'a [u8],
}

/// Area-averaged cells of one render over a region: mean RGB (0…1) per cell.
fn reduce(rgba: &[u8], w: usize, r: Region, cell: usize, (gw, gh): (usize, usize)) -> Vec<[f32; 3]> {
    let mut acc = vec![[0f32; 4]; gw * gh];
    for y in r.y0..r.y1 {
        let gy = (y - r.y0) / cell;
        for x in r.x0..r.x1 {
            let gx = (x - r.x0) / cell;
            let p = &rgba[(y * w + x) * 4..(y * w + x) * 4 + 3];
            let a = &mut acc[gy * gw + gx];
            a[0] += f32::from(p[0]);
            a[1] += f32::from(p[1]);
            a[2] += f32::from(p[2]);
            a[3] += 1.0;
        }
    }
    acc.iter().map(|a| { let n = a[3].max(1.0) * 255.0; [a[0] / n, a[1] / n, a[2] / n] }).collect()
}

fn ink_of(rgb: [f32; 3]) -> f32 {
    1.0 - (0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2])
}

/// Mean over a (2r+1)² window of a grid, borders clamped (summed-area table).
fn box_mean(g: &[f32], gw: usize, gh: usize, r: usize) -> Vec<f32> {
    let mut sat = vec![0f64; (gw + 1) * (gh + 1)];
    for y in 0..gh {
        let mut row = 0f64;
        for x in 0..gw {
            row += f64::from(g[y * gw + x]);
            sat[(y + 1) * (gw + 1) + x + 1] = sat[y * (gw + 1) + x + 1] + row;
        }
    }
    let mut out = vec![0f32; g.len()];
    for y in 0..gh {
        let (y0, y1) = (y.saturating_sub(r), (y + r + 1).min(gh));
        for x in 0..gw {
            let (x0, x1) = (x.saturating_sub(r), (x + r + 1).min(gw));
            let s = sat[y1 * (gw + 1) + x1] - sat[y0 * (gw + 1) + x1] - sat[y1 * (gw + 1) + x0] + sat[y0 * (gw + 1) + x0];
            out[y * gw + x] = (s / ((y1 - y0) * (x1 - x0)) as f64) as f32;
        }
    }
    out
}

/// 3×3 box blur of a grid, borders clamped.
fn blur3(g: &[f32], gw: usize, gh: usize) -> Vec<f32> {
    let mut out = vec![0f32; g.len()];
    for y in 0..gh {
        for x in 0..gw {
            let (mut s, mut n) = (0f32, 0f32);
            for yy in y.saturating_sub(1)..=(y + 1).min(gh - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(gw - 1) {
                    s += g[yy * gw + xx];
                    n += 1.0;
                }
            }
            out[y * gw + x] = s / n;
        }
    }
    out
}

/// Largest connected patch of a grid whose ink is outside the band the settings allow.
struct Patch {
    cells: usize,
    mean: f64,
    peak: f64,
}

/// Local patches on two blurred ink grids (expected, output): signed distance from the band,
/// averaged over PATCH_SMOOTH cells around (the render's own moiré swings both ways and mostly
/// cancels out, a piece of artwork gone pulls one way and stays), cells beyond
/// [`PATCH_CELL_TOL`] grouped 4-connected.
fn largest_patch(a_e: &[f32], a_o: &[f32], gw: usize, gh: usize, band: &dyn Fn(f32) -> (f32, f32)) -> Patch {
    let signed: Vec<f32> = a_e
        .iter()
        .zip(a_o)
        .map(|(&ve, &vo)| {
            let (lo, hi) = band(ve);
            if vo < lo {
                vo - lo
            } else if vo > hi {
                vo - hi
            } else {
                0.0
            }
        })
        .collect();
    let smooth = box_mean(&signed, gw, gh, PATCH_SMOOTH);
    let bad: Vec<bool> = smooth.iter().map(|v| v.abs() > PATCH_CELL_TOL).collect();
    let mut best = Patch { cells: 0, mean: 0.0, peak: 0.0 };
    let mut seen = vec![false; bad.len()];
    let mut stack = Vec::new();
    for start in 0..bad.len() {
        if !bad[start] || seen[start] {
            continue;
        }
        let (mut size, mut sum, mut peak) = (0usize, 0f64, 0f64);
        seen[start] = true;
        stack.push(start);
        while let Some(i) = stack.pop() {
            size += 1;
            let a = f64::from(smooth[i].abs());
            sum += a;
            peak = peak.max(a);
            let (x, y) = (i % gw, i / gw);
            let mut visit = |j: usize| {
                if bad[j] && !seen[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if x > 0 { visit(i - 1); }
            if x + 1 < gw { visit(i + 1); }
            if y > 0 { visit(i - gw); }
            if y + 1 < gh { visit(i + gw); }
        }
        if size > best.cells {
            best = Patch { cells: size, mean: sum / size as f64, peak };
        }
    }
    best
}

/// The pixels of a replaced draw on the page renders, without its anti-aliased border, and a
/// label for messages. A draw in a tiling pattern paints beyond its cell: its region is where
/// any of `with` differs from the page without bitmaps `nb`. `None`: outside the page, too
/// small to judge, or (tiled) painting nothing.
fn draw_region(c: &ReplacedImageCheck, t: &[f64; 6], w: usize, h: usize, nb: &[u8], with: &[&[u8]]) -> Option<(Region, String)> {
    let lum = |rgba: &[u8], i: usize| (u32::from(rgba[i * 4]) * 299 + u32::from(rgba[i * 4 + 1]) * 587 + u32::from(rgba[i * 4 + 2]) * 114) / 1000;
    let (mut r, what) = if c.tiled {
        let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0usize, 0usize);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let bg = lum(nb, i);
                if with.iter().any(|img| lum(img, i).abs_diff(bg) > 2) {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x + 1);
                    y1 = y1.max(y + 1);
                }
            }
        }
        if x0 >= x1 || y0 >= y1 {
            return None;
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
    // the image border is anti-aliased in both renders: leave it out when there is room
    if r.w() >= 8 {
        r.x0 += 1;
        r.x1 -= 1;
    }
    if r.h() >= 8 {
        r.y0 += 1;
        r.y1 -= 1;
    }
    if r.x1 <= r.x0 + 1 || r.y1 <= r.y0 + 1 {
        return None;
    }
    Some((r, what))
}

/// Check 2B on the page renders, reduced by area averaging to a coarse grid over the bitmap:
/// not pixel identity (a resampled bitmap never is), but "the bitmap is still there, readable,
/// the right way round, with the right colour, as the settings allow". Catches polarity,
/// mirroring, rotation, garbage, truncation, blank / solid output, a bitmap that ended up
/// under an opaque box, and a coloured stencil printed black.
fn check_image_visual(cx: &PageCtx<'_>, c: &ReplacedImageCheck, pr: &PageRenders<'_>) -> Result<ImageMetrics, ConformanceError> {
    let PageRenders { w, h, to_px: t, nb, orig, out, luma_orig: e, luma_out: o } = *pr;
    let s = cx.settings;
    let Some((r, what)) = draw_region(c, t, w, h, nb, &[orig, out]) else {
        return Ok(ImageMetrics { page: cx.page, ..Default::default() }); // outside the page or too small to judge
    };

    // ── reduce: about 72 dpi, between GRID_MIN and GRID_MAX cells on the long side ──
    let long = r.w().max(r.h());
    let mut cell = GRID_CELL_PX;
    if long / cell > GRID_MAX {
        cell = long.div_ceil(GRID_MAX);
    } else if long / cell < GRID_MIN {
        cell = 1;
    }
    let (gw, gh) = (r.w().div_ceil(cell), r.h().div_ceil(cell));
    let (c_nb, c_e, c_o) = (reduce(nb, w, r, cell, (gw, gh)), reduce(orig, w, r, cell, (gw, gh)), reduce(out, w, r, cell, (gw, gh)));
    // ink the bitmap adds over the page without bitmaps (negative where an opaque image is
    // lighter than what it covers): stencils over tints behave like stencils over paper
    let d_e: Vec<f32> = c_e.iter().zip(&c_nb).map(|(&a, &b)| ink_of(a) - ink_of(b)).collect();
    let d_o: Vec<f32> = c_o.iter().zip(&c_nb).map(|(&a, &b)| ink_of(a) - ink_of(b)).collect();
    let (b_e, b_o) = (blur3(&d_e, gw, gh), blur3(&d_o, gw, gh));
    let n = d_e.len() as f64;
    let mut m = ImageMetrics {
        page: cx.page,
        grid: (gw, gh, cell),
        ink_orig: d_e.iter().map(|&v| f64::from(v)).sum::<f64>() / n,
        ink_out: d_o.iter().map(|&v| f64::from(v)).sum::<f64>() / n,
        diff_pct: d_e.iter().zip(&d_o).map(|(&a, &b)| f64::from((a - b).abs())).sum::<f64>() / n * 100.0,
        ..Default::default()
    };
    let fail = |m: &ImageMetrics, msg: String| cx.fail(ConformanceFailureKind::Image, format!("{what}: {msg} [{m}]"), || debug_triple(e, o, w, h));

    // ── the band of ink the settings allow: holes, K value, DeviceGray, black lift ──
    let holes = if s.lighten_solid_blacks { s.black_coverage.clamp(0.0, 1.0) as f32 } else { 1.0 };
    let lift_tol = s.black_lift.max(0.0) * 0.5 + if s.adaptive_downscale { 0.04 } else { 0.0 };
    let (r_lo, r_hi) = ((cx.ink.lo * holes).min(1.0), cx.ink.hi.max(1.0));
    let band = |v: f32| -> (f32, f32) {
        let (a, b) = (v * r_lo, v * r_hi);
        (a.min(b) - lift_tol, a.max(b))
    };
    let outside = |orig: f32, out: f32| -> f32 {
        let (lo, hi) = band(orig);
        if out < lo {
            lo - out
        } else if out > hi {
            out - hi
        } else {
            0.0
        }
    };

    // ── structure ──
    let (std_e, std_o) = (grid_std(&b_e), grid_std(&b_o));
    let flat_orig = std_e <= FLAT_STD;
    if !flat_orig {
        // gone = flat, and flatter than the black settings can make it (K value, DeviceGray,
        // holes scale the contrast down: a sparse image just above FLAT_STD may end just under
        // it, real book: a thin strip with 0.4 % ink, K 85 % + DeviceGray + holes)
        if std_o <= FLAT_STD && std_o < 0.5 * f64::from(r_lo.clamp(0.0, 1.0)) * std_e {
            m.ncc = Some(0.0);
            return Err(fail(&m, "the image is gone, covered or uniform (blank, solid or unreadable)".into()));
        }
        m.ncc = Some(grid_ncc_raw(&b_e, &b_o).unwrap_or(0.0));
    }
    if let Some(v) = m.ncc {
        if v < 0.0 {
            return Err(fail(&m, format!("inverted (NCC {v:.3}), likely a wrong /Decode polarity")));
        }
        let strong = s.lighten_solid_blacks || s.black_lift > 0.05 || c.resize_factor > 2.5;
        let min_ncc = if strong { NCC_MIN_STRONG } else { NCC_MIN };
        if v < min_ncc {
            return Err(fail(&m, format!("does not match the original (NCC {v:.3} < {min_ncc})")));
        }
        // the draw written elsewhere than declared (2A checks the declared placement only):
        // the reduced grids line up better with an offset of whole cells
        if let Some((dx, dy, best)) = best_offset(&b_e, &b_o, gw, gh) {
            if best > v + SHIFT_GAIN {
                let pt = |c: i32| f64::from(c) * cell as f64 * 72.0 / (72.0 * f64::from(RENDER_SCALE));
                return Err(fail(&m, format!("shifted by about ({:.1}, {:.1}) pt (NCC {best:.3} vs {v:.3} in place)", pt(dx), pt(dy))));
            }
        }
    }

    // ── colour: coloured bitmap ink over a neutral background keeps its colour ──
    for i in 0..d_e.len() {
        let (ce, he) = chroma_hue(c_e[i]);
        let (cnb, _) = chroma_hue(c_nb[i]);
        if ce > COLOUR_MIN_CHROMA && cnb < COLOUR_NEUTRAL_BG && d_e[i] > COLOUR_MIN_INK {
            m.colour_cells += 1;
            let (co, ho) = chroma_hue(c_o[i]);
            if co < ce * 0.5 || hue_distance(he, ho) > COLOUR_MAX_HUE_SHIFT {
                m.colour_lost += 1;
            }
        }
    }
    if m.colour_lost >= COLOUR_MIN_CELLS && m.colour_lost * 4 > m.colour_cells {
        return Err(fail(&m, format!("the bitmap lost its colour on {} of {} coloured cells (a coloured mask printed black?)", m.colour_lost, m.colour_cells)));
    }
    // ── overall ink ──
    let over = outside(m.ink_orig as f32, m.ink_out as f32);
    if over > INK_TOL_GLOBAL {
        return Err(fail(&m, format!("overall ink {:.3} outside what the settings allow (original {:.3})", m.ink_out, m.ink_orig)));
    }

    // ── zones ──
    let (zx, zy) = ((gw / 4).clamp(1, 8), (gh / 4).clamp(1, 8));
    let mut zone_out = vec![0f32; zx * zy];
    for gy in 0..zy {
        for gx in 0..zx {
            let (x0, x1, y0, y1) = (gw * gx / zx, gw * (gx + 1) / zx, gh * gy / zy, gh * (gy + 1) / zy);
            let (mut se, mut so, mut k) = (0f32, 0f32, 0f32);
            for y in y0..y1 {
                for x in x0..x1 {
                    se += d_e[y * gw + x];
                    so += d_o[y * gw + x];
                    k += 1.0;
                }
            }
            zone_out[gy * zx + gx] = outside(se / k.max(1.0), so / k.max(1.0));
        }
    }
    m.worst_zone = zone_out.iter().cloned().fold(0.0, f32::max).into();
    let adjacent_bad = (0..zy).any(|y| {
        (0..zx).any(|x| {
            let v = zone_out[y * zx + x];
            v > ZONE_TOL_PAIR && ((x + 1 < zx && zone_out[y * zx + x + 1] > ZONE_TOL_PAIR) || (y + 1 < zy && zone_out[(y + 1) * zx + x] > ZONE_TOL_PAIR))
        })
    });
    if m.worst_zone > f64::from(ZONE_TOL_ONE) || adjacent_bad {
        return Err(fail(&m, format!("part of the image is missing, covered or changed (worst zone {:.3})", m.worst_zone)));
    }

    // ── local patches: connected cells outside the band (a piece of the artwork gone, covered
    //    or changed, too small for the zones, on any tone) ──
    //    On the absolute ink of the page (not the ink a bitmap adds over the page without
    //    bitmaps): a black stencil over black adds nothing, yet its holes may show the white
    //    stencil under it, which takes away at most what the coverage allows of what is printed.
    {
        let abs = |c: &[[f32; 3]]| blur3(&c.iter().map(|&v| ink_of(v)).collect::<Vec<f32>>(), gw, gh);
        let (a_e, a_o) = (abs(&c_e), abs(&c_o));
        let p = largest_patch(&a_e, &a_o, gw, gh, &band);
        // a cell is `cell` base pixels of a render at `RENDER_SCALE` × 72 dpi
        let cell_mm = cell as f64 * 25.4 / (72.0 * f64::from(RENDER_SCALE));
        m.patch_cells = p.cells;
        m.patch_mm2 = p.cells as f64 * cell_mm * cell_mm;
        m.patch_mean = p.mean;
        m.patch_peak = p.peak;
        if PATCH_MAX_MM2 > 0.0 && m.patch_mm2 > PATCH_MAX_MM2 {
            return Err(fail(&m, format!("a patch of {:.1} mm² of the image is missing, covered or changed", m.patch_mm2)));
        }
    }

    // ── cells where the ink vanished or appeared entirely (no resample or screen does that) ──
    for (&ve, &vo) in b_e.iter().zip(&b_o) {
        if ve > CELL_INKED && vo < CELL_EMPTY {
            m.cells_lost += 1;
        } else if ve < CELL_EMPTY && vo > CELL_INKED {
            m.cells_gained += 1;
        }
    }
    let cells_max = CELLS_CHANGED_MIN.max((n * CELLS_CHANGED_FRACTION) as usize);
    if m.cells_lost >= cells_max || m.cells_gained >= cells_max {
        return Err(fail(&m, format!("ink vanished on {} cells / appeared on {} cells (covered, cut or misplaced?)", m.cells_lost, m.cells_gained)));
    }

    Ok(m)
}

/// The renders of one draw for the presence check (RGBA, same size): expected original and
/// output, each with and without the image (without every touched image, or without this one
/// only when it overlaps another replaced draw).
struct PresenceRenders<'a> {
    w: usize,
    h: usize,
    to_px: &'a [f64; 6],
    orig_base: &'a [u8],
    orig: &'a [u8],
    out_base: &'a [u8],
    out: &'a [u8],
}

/// Presence check of one replaced draw, on 72 dpi pixels: what the image changes on its page
/// (the page minus the same page without it), original against output. It fails only when the
/// resampled image is not there: not written, hidden under something opaque, blank or solid,
/// inverted, other pixels, or a part of it gone. How well it was resampled is not judged (that
/// is the conformance check).
fn check_image_presence(cx: &PageCtx<'_>, c: &ReplacedImageCheck, pr: &PresenceRenders<'_>) -> Result<ImageMetrics, ConformanceError> {
    let PresenceRenders { w, h, to_px: t, orig_base, orig, out_base, out } = *pr;
    let s = cx.settings;
    let Some((r, what)) = draw_region(c, t, w, h, orig_base, &[orig, out]) else {
        return Ok(ImageMetrics { page: cx.page, ..Default::default() });
    };
    let long = r.w().max(r.h());
    let cell = if long > GRID_MAX { long.div_ceil(GRID_MAX) } else { 1 };
    let (gw, gh) = (r.w().div_ceil(cell), r.h().div_ceil(cell));
    // signed change of ink (1 − luma) the image makes: positive where it prints, negative where
    // an opaque image or a white mask lightens what is under it
    let added = |with: &[u8], without: &[u8]| -> Vec<f32> {
        let (a, b) = (reduce(with, w, r, cell, (gw, gh)), reduce(without, w, r, cell, (gw, gh)));
        a.iter().zip(&b).map(|(&x, &y)| ink_of(x) - ink_of(y)).collect()
    };
    let (d_e, d_o) = (added(orig, orig_base), added(out, out_base));
    let n = d_e.len() as f64;
    let mean_abs = |g: &[f32]| g.iter().map(|&v| f64::from(v.abs())).sum::<f64>() / n;
    let mut m = ImageMetrics {
        page: cx.page,
        grid: (gw, gh, cell),
        // here: how visible the image is (mean absolute change), original and output
        ink_orig: mean_abs(&d_e),
        ink_out: mean_abs(&d_o),
        diff_pct: d_e.iter().zip(&d_o).map(|(&a, &b)| f64::from((a - b).abs())).sum::<f64>() / n * 100.0,
        ..Default::default()
    };
    let fail = |m: &ImageMetrics, msg: String| {
        cx.fail(ConformanceFailureKind::Presence, format!("{what}: {msg} [{m}]"), || {
            let luma = |rgba: &[u8]| rgba.as_chunks::<4>().0.iter().map(|p| ((p[0] as u32 * 299 + p[1] as u32 * 587 + p[2] as u32 * 114 + 500) / 1000) as u8).collect::<Vec<u8>>();
            debug_triple(&luma(orig), &luma(out), w, h)
        })
    };
    // the black settings may lower the contrast (K value, DeviceGray, holes), never remove it
    let holes = if s.lighten_solid_blacks { s.black_coverage.clamp(0.0, 1.0) as f32 } else { 1.0 };
    let r_lo = (cx.ink.lo * holes).clamp(0.0, 1.0);
    let (vis_e, vis_o) = (m.ink_orig, m.ink_out);

    // ── visibility ──
    if vis_e < PRESENCE_FLAT_INK {
        // the original image shows nothing here (blank, or hidden). If the output does show
        // something, either a blank image came out printed or the rasterizer could not draw the
        // original (inherited resources it does not follow, …): the renders cannot tell which,
        // so the draw is reported as not verifiable instead of stopping a good book
        m.unverified = vis_o > PRESENCE_APPEAR;
        return Ok(m);
    }
    if vis_o < 0.5 * f64::from(r_lo) * vis_e {
        m.ncc = Some(0.0);
        return Err(fail(&m, format!("the resampled image is missing, covered or blank (change {vis_o:.3}, original {vis_e:.3})")));
    }
    // the same, zone by zone (up to 4×4, at least 8 cells a side): a part of the image hidden or
    // gone, also on line art too fine or a tone too even to show any shape at 72 dpi
    {
        let (zx, zy) = ((gw / 8).clamp(1, 4), (gh / 8).clamp(1, 4));
        let mut zones = vec![(0f64, 0f64); zx * zy];
        for y in 0..gh {
            for x in 0..gw {
                let i = y * gw + x;
                let z = &mut zones[(y * zy / gh) * zx + x * zx / gw];
                z.0 += f64::from(d_e[i].abs());
                z.1 += f64::from(d_o[i].abs());
            }
        }
        let total: f64 = zones.iter().map(|z| z.0).sum();
        let min_signal = PRESENCE_ZONE_MIN_SIGNAL.max(0.25 * total / zones.len() as f64);
        if let Some((zi, z)) = zones.iter().enumerate().filter(|(_, z)| z.0 >= min_signal).find(|(_, z)| z.1 < PRESENCE_ZONE_KEEP * f64::from(r_lo) * z.0) {
            m.worst_zone = 1.0 - z.1 / z.0;
            return Err(fail(&m, format!("part of the resampled image is missing or covered (zone {} of {}×{} shows {:.0} % of the original)", zi + 1, zx, zy, 100.0 * z.1 / z.0)));
        }
    }
    // shape comparisons need contrast: when the settings took most of it away (K 10 % with the
    // screen leaves a few grey levels at 72 dpi) the shape is noise, and the visibility checks
    // above are what can be judged
    if vis_o < PRESENCE_SHAPE_MIN_VIS && vis_o < PRESENCE_SHAPE_MIN_RATIO * vis_e {
        return Ok(m);
    }
    // shape comparisons: with the screen, solid blacks legitimately lighten down to its coverage
    // while thin whites keep their black edges, which may even reverse the shading at 72 dpi.
    // Above the coverage everything counts as solid black, in the original and in the output.
    let (d_e, d_o) = if s.lighten_solid_blacks && holes < 1.0 {
        let (se, so) = (holes, r_lo);
        (d_e.iter().map(|&v| v.min(se)).collect::<Vec<f32>>(), d_o.iter().map(|&v| v.min(so)).collect::<Vec<f32>>())
    } else {
        (d_e, d_o)
    };
    let (b_e, b_o) = (blur3(&d_e, gw, gh), blur3(&d_o, gw, gh));
    let std_e = grid_std(&b_e);
    if std_e <= FLAT_STD {
        // uniform even at 72 dpi (a screen tone, a flat tint): only how visible it is
        if vis_o > (vis_e * f64::from(cx.ink.hi.max(1.0)) * 1.5 + 0.05).min(1.0) {
            return Err(fail(&m, format!("the resampled image is damaged (change {vis_o:.3}, original {vis_e:.3})")));
        }
        return Ok(m);
    }

    // ── the same picture ──
    let ncc = grid_ncc_raw(&b_e, &b_o).unwrap_or(0.0);
    m.ncc = Some(ncc);
    if ncc < 0.0 {
        return Err(fail(&m, format!("the resampled image is inverted (NCC {ncc:.3})")));
    }
    if ncc < PRESENCE_NCC_MIN {
        return Err(fail(&m, format!("the resampled image is damaged or out of place (NCC {ncc:.3} < {PRESENCE_NCC_MIN})")));
    }

    // ── a part hidden or missing ──
    // The output is the original scaled by what the settings do (K value, DeviceGray, screen; an
    // opaque image over a tint also shifts it): fitted as out ≈ k·orig + b.
    let mean = |g: &[f32]| g.iter().map(|&v| f64::from(v)).sum::<f64>() / g.len() as f64;
    let (mean_e, mean_o) = (mean(&b_e), mean(&b_o));
    let (mut cov, mut var) = (0f64, 0f64);
    for (&ve, &vo) in b_e.iter().zip(&b_o) {
        cov += (f64::from(ve) - mean_e) * (f64::from(vo) - mean_o);
        var += (f64::from(ve) - mean_e).powi(2);
    }
    let k = if var > 0.0 { cov / var } else { 0.0 };
    // inner cells (all 8 neighbours inked too: a correct resample moves the outline by a
    //     fraction of a pixel, a good share of the cells of a small image) that lost more than
    //     half of the contrast the fit expects there
    let inked_at = |x: usize, y: usize| f64::from(b_e[y * gw + x]) > mean_e + std_e;
    let inked: Vec<usize> = (0..b_e.len())
        .filter(|&i| {
            let (x, y) = (i % gw, i / gw);
            x > 0 && y > 0 && x + 1 < gw && y + 1 < gh && (y - 1..=y + 1).all(|yy| (x - 1..=x + 1).all(|xx| inked_at(xx, yy)))
        })
        .collect();
    m.cells_lost = inked.iter().filter(|&&i| f64::from(b_o[i]) - mean_o < 0.5 * k * (f64::from(b_e[i]) - mean_e)).count();
    let lost_max = PRESENCE_LOST_MIN.max((inked.len() as f64 * PRESENCE_LOST_FRACTION) as usize);
    if m.cells_lost >= lost_max {
        return Err(fail(&m, format!("part of the resampled image is missing or covered ({} of {} inked cells lost)", m.cells_lost, inked.len())));
    }
    Ok(m)
}

fn check_page_presence(
    docs: &Docs,
    page: u32,
    checks: &[&ReplacedImageCheck],
    isolate: &[Option<ObjectId>],
    cx: &PageCtx<'_>,
    cancel: &AtomicBool,
) -> Result<Vec<ImageMetrics>, ConformanceError> {
    let cancelled = || if cancel.load(Ordering::Relaxed) { Err(ConformanceError::Cancelled) } else { Ok(()) };
    let scale = {
        let pages = docs.out.pages();
        let p = pages.get(page as usize - 1).ok_or_else(|| ConformanceError::Internal(format!("page {page} missing in the processed render")))?;
        page_scale_at(p, PRESENCE_SCALE)
    };
    let render = |pdf: &Pdf| render_page(pdf, page, Some(scale)).map_err(ConformanceError::Internal);
    let e_nb = render(&docs.orig_nb)?;
    cancelled()?;
    let e = render(&docs.orig_exp)?;
    cancelled()?;
    let o_nb = render(&docs.out_nb)?;
    cancelled()?;
    let o = render(&docs.out)?;
    cancelled()?;
    let size_ok = |r: &Raster| (r.w, r.h) == (e.w, e.h);
    if !size_ok(&e_nb) || !size_ok(&o_nb) || !size_ok(&o) {
        return Err(cx.fail(ConformanceFailureKind::Presence, "page size changed".into(), empty_debug));
    }
    // pages without one image, rendered once per image
    let mut iso_renders: HashMap<ObjectId, (Raster, Raster)> = HashMap::new();
    let mut metrics = Vec::new();
    let mut checked_tiled = false;
    for (k, c) in checks.iter().enumerate() {
        if c.tiled {
            if checked_tiled {
                continue;
            }
            checked_tiled = true;
        }
        cancelled()?;
        let iso = isolate.get(k).copied().flatten().and_then(|id| docs.isolated.get(&id).map(|d| (id, d)));
        let (orig_base, out_base) = match iso {
            Some((id, (de, dout))) => {
                if let std::collections::hash_map::Entry::Vacant(slot) = iso_renders.entry(id) {
                    let (a, b) = (render(de)?, render(dout)?);
                    if !size_ok(&a) || !size_ok(&b) {
                        return Err(cx.fail(ConformanceFailureKind::Presence, "page size changed".into(), empty_debug));
                    }
                    slot.insert((a, b));
                }
                let (a, b) = &iso_renders[&id];
                (&a.rgba, &b.rgba)
            }
            None => (&e_nb.rgba, &o_nb.rgba),
        };
        let pr = PresenceRenders { w: e.w, h: e.h, to_px: &e.to_px, orig_base, orig: &e.rgba, out_base, out: &o.rgba };
        metrics.push(check_image_presence(cx, c, &pr)?);
    }
    Ok(metrics)
}

struct Docs {
    orig_nb: Pdf,
    out_nb: Pdf,
    orig_exp: Pdf,
    out: Pdf,
    /// The original as it is (only pages with removals), and their trim boxes.
    orig_true: Option<Pdf>,
    trims: HashMap<u32, Rect>,
    /// Presence check, overlapping draws: expected original and output without that one image
    /// (key: the original image XObject).
    isolated: HashMap<ObjectId, (Pdf, Pdf)>,
}

fn check_page(docs: &Docs, page: u32, checks: &[&ReplacedImageCheck], cx: &PageCtx<'_>, cancel: &AtomicBool) -> Result<Vec<ImageMetrics>, ConformanceError> {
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
    let e_r = render(&docs.orig_exp)?;
    let (ew, eh, t, e) = (e_r.w, e_r.h, e_r.to_px, e_r.luma());
    cancelled()?;
    let o_r = render(&docs.out)?;
    let (ow, oh, o) = (o_r.w, o_r.h, o_r.luma());
    if (ew, eh) != (ow, oh) || (ew, eh) != (a_l.len() / eh.max(1), eh) {
        return Err(cx.fail(ConformanceFailureKind::Overlay, "page size changed".into(), empty_debug));
    }
    let (w, h) = (ew, eh);
    // 2A first: a wrong placement is an image problem even when it also shows as overlay
    for c in checks {
        check_geometry(cx, c, &e, &o, w, h)?;
    }
    if let (Some(orig_true), Some(trim)) = (&docs.orig_true, docs.trims.get(&page)) {
        let tr = render(orig_true)?;
        if (tr.w, tr.h) == (w, h) {
            check_removals(cx, &tr.luma(), &e, w, h, &t, trim)?;
        }
        cancelled()?;
    }
    let factor = f64::from(ZOOM_DPI) / (72.0 * f64::from(scale));
    let zoom = |r: Region| -> Result<ZoomCounts, ConformanceError> {
        cancelled()?;
        let (zw, zh, ze) = render_crop(&docs.orig_exp, page, scale, r, factor).map_err(ConformanceError::Internal)?;
        let (_, _, zo) = render_crop(&docs.out, page, scale, r, factor).map_err(ConformanceError::Internal)?;
        let (paper_on_ink, ink_core) = paper_on_ink(&ze, &zo, zw, zh);
        Ok(ZoomCounts { ink_on_paper: ink_on_paper(&ze, &zo, zw, zh), paper_on_ink, ink_core })
    };
    // boxes of the replaced draws (tiled pattern images paint beyond their cell: not boxed)
    let boxes: Vec<Region> = checks
        .iter()
        .filter(|c| !c.tiled)
        .map(|c| {
            let (x0, y0, x1, y1) = rect_to_px(&t, &Rect::placed(Affine::from_array(c.orig_ctm)));
            Region {
                x0: x0.floor().clamp(0.0, w as f64) as usize,
                y0: y0.floor().clamp(0.0, h as f64) as usize,
                x1: x1.ceil().clamp(0.0, w as f64) as usize,
                y1: y1.ceil().clamp(0.0, h as f64) as usize,
            }
        })
        .collect();
    check_overlay(cx, &a_l, &e, &o, w, h, &boxes, &zoom)?;
    cancelled()?;

    // ── 2B ──
    let pr = PageRenders { w, h, to_px: &t, nb: &a.rgba, orig: &e_r.rgba, out: &o_r.rgba, luma_orig: &e, luma_out: &o };
    let mut metrics = Vec::new();
    let mut checked_tiled = false;
    for c in checks {
        if c.tiled {
            if checked_tiled {
                continue;
            }
            checked_tiled = true;
        }
        cancelled()?;
        metrics.push(check_image_visual(cx, c, &pr)?);
    }
    cancelled()?;
    check_ink_lost(cx, &e, &o, w, h, &zoom)?;
    Ok(metrics)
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

/// Like [`verify_modified_pages_report`], returning only how many pages were verified.
pub fn verify_modified_pages_owned(
    orig_doc: Document,
    out_doc: &Document,
    plan: &ConformancePlan,
    settings: &Settings,
    capture_debug: bool,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<usize, ConformanceError> {
    verify_modified_pages_report(Original::Loaded(orig_doc), out_doc, plan, settings, capture_debug, cancel, progress).map(|(n, _)| n)
}

/// The original document the check compares against.
pub enum Original {
    /// Loaded in full (tests, or a file the index refused).
    Loaded(Document),
    /// The skeleton kept when the job loaded the input; each block reads its streams from disk.
    Indexed(crate::pdf::original::OriginalIndex),
}

impl Original {
    fn doc(&self) -> &Document {
        match self {
            Original::Loaded(d) => d,
            Original::Indexed(i) => i.skeleton(),
        }
    }

    /// The pages in `keep` with everything they draw, contents included.
    fn subset(&self, keep: &HashSet<u32>) -> Result<Document, ConformanceError> {
        let mut d = page_subset(self.doc(), keep);
        if let Original::Indexed(i) = self {
            i.fill(&mut d).map_err(ConformanceError::Internal)?;
        }
        Ok(d)
    }
}

/// Like [`verify_modified_pages`], with the original either loaded or indexed (see
/// [`Original`]). Returns the pages verified and what check 2B measured on each replaced draw
/// (page order).
pub fn verify_modified_pages_report(
    orig: Original,
    out_doc: &Document,
    plan: &ConformancePlan,
    settings: &Settings,
    capture_debug: bool,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<(usize, Vec<ImageMetrics>), ConformanceError> {
    verify_pages(orig, out_doc, plan, settings, capture_debug, cancel, progress, Level::Full)
}

/// Rough bytes of rendering one page for the presence check: hayro decodes each touched
/// bitmap at full resolution to RGBA, in the expected original and in the output.
fn presence_render_bytes(checks: &[&ReplacedImageCheck]) -> u64 {
    let px: f64 = checks
        .iter()
        .map(|c| {
            let [a, b, cc, d, ..] = c.orig_ctm;
            let out = (a * d - b * cc).abs() * (c.page_res_x / 72.0) * (c.page_res_y / 72.0);
            out * (1.0 + c.resize_factor.clamp(0.0, 16.0).powi(2))
        })
        .sum();
    (px * 4.0) as u64 + (64 << 20)
}

/// The presence check, always on when the conformance check is off: on every page with a
/// resampled image, each one must be in the output, in its place, readable and visible
/// (renders at 72 dpi, see [`check_image_presence`]). Returns the pages checked and the
/// measures of each replaced draw.
pub fn verify_presence_report(
    orig: Original,
    out_doc: &Document,
    plan: &ConformancePlan,
    settings: &Settings,
    capture_debug: bool,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize, usize) + Sync),
) -> Result<(usize, Vec<ImageMetrics>), ConformanceError> {
    verify_pages(orig, out_doc, plan, settings, capture_debug, cancel, progress, Level::Presence)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    /// The conformance check: every modified page, all checks, 144 dpi.
    Full,
    /// The presence check: pages with resampled images only, 72 dpi.
    Presence,
}

#[allow(clippy::too_many_arguments)]
fn verify_pages(
    mut orig: Original,
    out_doc: &Document,
    plan: &ConformancePlan,
    settings: &Settings,
    capture_debug: bool,
    cancel: &AtomicBool,
    progress: &(dyn Fn(usize, usize) + Sync),
    level: Level,
) -> Result<(usize, Vec<ImageMetrics>), ConformanceError> {
    let mut pages = plan.modified_pages.clone();
    if level == Level::Presence {
        pages = plan.replaced_images.iter().map(|c| c.page).collect();
    }
    pages.sort_unstable();
    pages.dedup();
    pages.retain(|&p| p > 0);
    if pages.is_empty() {
        return Ok((0, Vec::new()));
    }
    let cancelled = || if cancel.load(Ordering::Relaxed) { Err(ConformanceError::Cancelled) } else { Ok(()) };
    let page_count = out_doc.get_pages().len() as u32;
    if orig.doc().get_pages().len() as u32 != page_count {
        return Err(ConformanceError::Internal("page count differs between original and processed document".into()));
    }
    pages.retain(|&p| p <= page_count);
    let keep_set: HashSet<u32> = pages.iter().copied().collect();

    // pages with removals: their trim boxes, for check 3
    let removal_pages: HashSet<u32> =
        if level == Level::Presence { HashSet::new() } else { plan.removed_draws.iter().map(|r| r.page).filter(|p| keep_set.contains(p)).collect() };
    let mut trims: HashMap<u32, Rect> = HashMap::new();
    for (num, id) in orig.doc().get_pages() {
        if removal_pages.contains(&num) {
            if let Some(t) = crate::pdf::scan::trim_box(orig.doc(), id) {
                trims.insert(num, t);
            }
        }
    }
    cancelled()?;
    // the original as loaded is not needed beyond the verified pages
    if let Original::Loaded(d) = &mut orig {
        strip_unverified_pages(d, &keep_set);
    }
    let ink = ink_range(settings);
    let mut by_page: HashMap<u32, Vec<&ReplacedImageCheck>> = HashMap::new();
    for c in &plan.replaced_images {
        by_page.entry(c.page).or_default().push(c);
    }
    // presence check: draws overlapping another replaced draw of their page are judged against
    // the page without that image only (the page without every touched image would mix the
    // two contributions, and one image could vanish under the other's texture)
    let mut isolate_by_page: HashMap<u32, Vec<Option<ObjectId>>> = HashMap::new();
    for (i, c) in plan.replaced_images.iter().enumerate() {
        let iso = (level == Level::Presence && !c.tiled)
            .then(|| plan.replaced_orig_xobjects.get(i).copied().flatten())
            .flatten()
            .filter(|id| plan.out_xobjects_of.get(id).is_some_and(|o| !o.is_empty()))
            .filter(|_| {
                let r = Rect::placed(Affine::from_array(c.orig_ctm));
                plan.replaced_images.iter().enumerate().any(|(j, d)| {
                    j != i && d.page == c.page && !d.tiled && {
                        let q = Rect::placed(Affine::from_array(d.orig_ctm));
                        r.min_x.max(q.min_x) < r.max_x.min(q.max_x) && r.min_y.max(q.min_y) < r.max_y.min(q.max_y)
                    }
                })
            });
        isolate_by_page.entry(c.page).or_default().push(iso);
    }

    let total = pages.len();
    progress(0, total);
    let done = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failures: Mutex<Vec<ConformanceError>> = Mutex::new(Vec::new());
    let all_metrics: Mutex<Vec<ImageMetrics>> = Mutex::new(Vec::new());
    let empty: Vec<&ReplacedImageCheck> = Vec::new();
    let open = |d: Document| owned_doc_to_pdf_bytes(d).and_then(open_pdf).map_err(ConformanceError::Internal);

    // blocks of pages: the four (five with removals) documents of one block are built,
    // rendered and freed before the next, so memory follows the block, not the book
    for block in pages.chunks(VERIFY_BLOCK_PAGES) {
        cancelled()?;
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let block_set: HashSet<u32> = block.iter().copied().collect();
        let block_removals: HashSet<u32> = removal_pages.intersection(&block_set).copied().collect();
        // the original as it is, to check that nothing printed went with the removals
        let orig_true = if block_removals.is_empty() { None } else { Some(open(orig.subset(&block_removals)?)?) };
        let orig_block = orig.subset(&block_set)?;
        let orig_nb = open(without_images(&orig_block, &plan.touched_orig_xobjects))?;
        cancelled()?;
        let removed: Vec<RemovedDraw> = plan.removed_draws.iter().filter(|r| block_set.contains(&r.page)).cloned().collect();
        let exp_doc = if removed.is_empty() { orig_block } else { expected_original(orig_block, &removed).map_err(ConformanceError::Internal)? };
        cancelled()?;
        let out_block = page_subset(out_doc, &block_set);
        let out_nb = open(without_images(&out_block, &plan.touched_out_xobjects))?;
        cancelled()?;
        // pages without one image only, for the overlapping draws of the presence check
        let mut isolated: HashMap<ObjectId, (Pdf, Pdf)> = HashMap::new();
        for id in block.iter().filter_map(|p| isolate_by_page.get(p)).flatten().flatten() {
            if isolated.contains_key(id) {
                continue;
            }
            let outs = plan.out_xobjects_of.get(id).cloned().unwrap_or_default();
            let e = open(without_images(&exp_doc, &HashSet::from([*id])))?;
            let o = open(without_images(&out_block, &outs))?;
            isolated.insert(*id, (e, o));
            cancelled()?;
        }
        let orig_exp = open(exp_doc)?;
        cancelled()?;
        let out = open(out_block)?;
        let block_trims: HashMap<u32, Rect> = trims.iter().filter(|(p, _)| block_set.contains(p)).map(|(p, r)| (*p, *r)).collect();
        let docs = Docs { orig_nb, out_nb, orig_exp, out, orig_true, trims: block_trims, isolated };

        let max_page_px = block
            .iter()
            .filter_map(|&p| docs.out.pages().get(p as usize - 1))
            .map(|page| {
                let (pw, ph) = page.render_dimensions();
                let s = f64::from(if level == Level::Presence { page_scale_at(page, PRESENCE_SCALE) } else { page_scale(page) });
                f64::from(pw) * s * f64::from(ph) * s
            })
            .fold(0.0f64, f64::max);
        let mut threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
        if max_page_px > 10_000_000.0 {
            threads = threads.min(2);
        }
        if level == Level::Presence {
            // hayro decodes every bitmap at full resolution whatever the render scale: the
            // threads together stay within half the engine budget (the job holds the rest)
            let per_thread = block.iter().map(|p| presence_render_bytes(by_page.get(p).unwrap_or(&empty))).max().unwrap_or(0).max(1);
            threads = threads.min(((crate::memory::engine_budget() / 2) / per_thread).clamp(1, 4) as usize);
        }
        let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| ConformanceError::Internal(e.to_string()))?;
        pool.install(|| {
            block.par_iter().for_each(|&page| {
                if stop.load(Ordering::Relaxed) || cancel.load(Ordering::Relaxed) {
                    return;
                }
                let cx = PageCtx { page, capture_debug, settings, ink };
                let checks = by_page.get(&page).unwrap_or(&empty);
                let checked = match level {
                    Level::Full => check_page(&docs, page, checks, &cx, cancel),
                    Level::Presence => check_page_presence(&docs, page, checks, isolate_by_page.get(&page).map_or(&[][..], |v| v.as_slice()), &cx, cancel),
                };
                match checked {
                    Ok(m) => {
                        all_metrics.lock().unwrap_or_else(|p| p.into_inner()).extend(m);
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
    }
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
    let mut metrics = all_metrics.into_inner().unwrap_or_else(|p| p.into_inner());
    metrics.sort_by_key(|m| m.page);
    Ok((done.into_inner(), metrics))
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
            ..Default::default()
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
    fn hairline_of_bitmap_inside_balloon_is_an_overlay_failure() {
        let (orig, page, im) = original();
        // two device pixels (0.12 pt at 1200 dpi) of the bitmap leaking into the white balloon
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(false), "", "q 20 0 0 0.12 320 345 cm /JBJ_Im0_1 Do Q", BALLOON);
        assert_eq!(kind(run(&orig, im, &out, new_im, ORIG_CTM)), ConformanceFailureKind::Overlay);
    }

    #[test]
    fn edge_moved_by_one_device_pixel_passes() {
        // resampled placement may move an edge by a device pixel next to white paper
        let (orig, page, im) = original();
        let ctm = [128.0, 0.0, 0.0, 128.0, 100.06, 99.94];
        let (out, new_im) = processed(&orig, page, ctm, pattern(false), "", "", BALLOON);
        assert_eq!(run(&orig, im, &out, new_im, ctm).unwrap(), 1);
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
        let s2 = s;
        let c = ReplacedImageCheck { page: 1, orig_ctm: [50.0, 0.0, 0.0, 50.0, 20.0, 20.0], target_ctm: [50.0, 0.0, 0.0, 50.0, 20.0, 20.0], rotation: 0.0, page_res_x: 600.0, page_res_y: 600.0, resize_factor: 1.0, tiled: false };
        synthetic_visual(&ia, &ib, w, h, &c, s2)
    }

    /// Ink maps (0 = paper, 1 = black) → gray RGBA renders over white paper, then check 2B.
    fn synthetic_visual(ia: &[f32], ib: &[f32], w: usize, h: usize, c: &ReplacedImageCheck, s: &Settings) -> Result<(), ConformanceError> {
        let rgba = |v: &[f32]| v.iter().flat_map(|x| { let l = ((1.0 - x) * 255.0) as u8; [l, l, l, 255] }).collect::<Vec<u8>>();
        let lum = |v: &[f32]| v.iter().map(|x| ((1.0 - x) * 255.0) as u8).collect::<Vec<u8>>();
        let cx = PageCtx { page: 1, capture_debug: false, settings: s, ink: ink_range(s) };
        let (ra, rb, bg) = (rgba(ia), rgba(ib), vec![255u8; w * h * 4]);
        let (la, lb) = (lum(ia), lum(ib));
        let pr = PageRenders { w, h, to_px: &[1.0, 0.0, 0.0, 1.0, 0.0, 0.0], nb: &bg, orig: &ra, out: &rb, luma_orig: &la, luma_out: &lb };
        check_image_visual(&cx, c, &pr).map(|_| ())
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
        // moved by 3 px inside its box: a sharp pattern no longer matches, a smooth one is found shifted
        assert!(detail(visual(|a, x, y| a[y * w + x.saturating_sub(3)], &s)).contains("match"));
        // (with NCC_MIN at 0.95 the smooth shift already fails the correlation, NCC 0.904)
        let smooth = detail(visual_with(true, |a, x, y| a[y * w + x.saturating_sub(3)], &s));
        assert!(smooth.contains("shifted") || smooth.contains("does not match"), "{smooth}");
        assert!(visual_with(true, |a, x, y| a[y * w + x], &s).is_ok());
        // much lighter everywhere (lost black): the cell bounds catch it
        assert!(detail(visual(|a, x, y| a[y * w + x] * 0.5, &s)).contains("ink"));
        // with holes at 85 % a 15 % lighter black is fine
        let holes = Settings { lighten_solid_blacks: true, black_coverage: 0.85, ..Settings::default() };
        assert!(visual(|a, x, y| a[y * w + x] * 0.85, &holes).is_ok());
        // a mirrored image does not correlate
        assert!(visual(|a, x, y| if (20..70).contains(&x) { a[y * w + (89 - x)] } else { a[y * w + x] }, &s).is_err());
    }

    /// Real book (HunterXHunter 10 p. 151): a sparse strip just above the flatness threshold,
    /// its contrast scaled by K 85 % / DeviceGray, is not "gone"; a really blank one still is.
    #[test]
    fn sparse_image_with_lower_black_is_not_gone() {
        let (w, h) = (100usize, 100usize);
        // thin dark ticks every 10 rows: contrast just above FLAT_STD once averaged
        let ia: Vec<f32> = (0..w * h).map(|i| { let (x, y) = (i % w, i / w); if (20..70).contains(&x) && (20..70).contains(&y) && y % 10 == 0 && x % 2 == 0 { 0.44 } else { 0.0 } }).collect();
        let c = ReplacedImageCheck { page: 1, orig_ctm: [50.0, 0.0, 0.0, 50.0, 20.0, 20.0], target_ctm: [50.0, 0.0, 0.0, 50.0, 20.0, 20.0], rotation: 0.0, page_res_x: 600.0, page_res_y: 600.0, resize_factor: 1.0, tiled: false };
        let k = Settings { rewrite_black: true, mask_black_level: 0.85, device_gray: true, ..Settings::default() };
        let lighter: Vec<f32> = ia.iter().map(|v| v * 0.8).collect();
        assert!(synthetic_visual(&ia, &lighter, w, h, &c, &k).is_ok(), "{:?}", synthetic_visual(&ia, &lighter, w, h, &c, &k).err());
        let blank = vec![0f32; w * h];
        assert!(detail(synthetic_visual(&ia, &blank, w, h, &c, &k)).contains("gone"));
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
        // the strip (0…20 pt) lies in the bleed, outside the trim box
        pd.set("TrimBox", vec![30.into(), 30.into(), 470.into(), 470.into()]);
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(false), "", "", BALLOON);
        let mut plan = ConformancePlan {
            modified_pages: vec![1],
            touched_orig_xobjects: [im, strip].into_iter().collect(),
            touched_out_xobjects: [new_im].into_iter().collect(),
            replaced_images: vec![],
            removed_draws: vec![RemovedDraw { page: 1, page_id: page, owner_id: None, name_in_owner: "Strip".into(), occurrence: 0, path: vec![] }],
            ..Default::default()
        };
        let ok = verify_modified_pages(&orig, &out, &plan, &Settings::default(), false, &AtomicBool::new(false), &|_, _| {});
        assert_eq!(ok.unwrap(), 1);
        // a removal nobody declared: the strip's solid ink turned into paper
        plan.removed_draws.clear();
        match verify_modified_pages(&orig, &out, &plan, &Settings::default(), false, &AtomicBool::new(false), &|_, _| {}) {
            Err(ConformanceError::Failed(f)) => assert!(f.kind == ConformanceFailureKind::Overlay && f.detail.contains("white paper"), "{f:?}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn removal_with_ink_inside_the_trim_box_fails() {
        let (mut orig, page, im) = original();
        let strip = orig.add_object(stencil(pattern(false)));
        // 40 pt wide, 32 of them outside the trim box (x < 30): mostly outside, yet 8 pt of ink inside
        let content = format!("q 128 0 0 128 100 100 cm /Im0 Do Q q 40 0 0 40 -2 200 cm /Strip Do Q {BALLOON}");
        let cid = orig.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let pd = orig.get_dictionary_mut(page).unwrap();
        pd.set("Contents", cid);
        pd.set("Resources", dictionary! { "XObject" => dictionary! { "Im0" => im, "Strip" => strip } });
        pd.set("TrimBox", vec![30.into(), 30.into(), 470.into(), 470.into()]);
        let (out, new_im) = processed(&orig, page, ORIG_CTM, pattern(false), "", "", BALLOON);
        let plan = ConformancePlan {
            modified_pages: vec![1],
            touched_orig_xobjects: [im, strip].into_iter().collect(),
            touched_out_xobjects: [new_im].into_iter().collect(),
            replaced_images: vec![],
            removed_draws: vec![RemovedDraw { page: 1, page_id: page, owner_id: None, name_in_owner: "Strip".into(), occurrence: 0, path: vec![] }],
            ..Default::default()
        };
        match verify_modified_pages(&orig, &out, &plan, &Settings::default(), false, &AtomicBool::new(false), &|_, _| {}) {
            Err(ConformanceError::Failed(f)) => assert_eq!(f.kind, ConformanceFailureKind::Removal, "{f:?}"),
            other => panic!("{other:?}"),
        }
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
        let s = Settings::default();
        let c = ReplacedImageCheck { page: 1, orig_ctm: [200.0, 0.0, 0.0, 200.0, 0.0, 0.0], target_ctm: [200.0, 0.0, 0.0, 200.0, 0.0, 0.0], rotation: 0.0, page_res_x: 600.0, page_res_y: 600.0, resize_factor: 1.0, tiled: false };
        assert!(matches!(synthetic_visual(&ia, &ib, w, h, &c, &s), Err(ConformanceError::Failed(f)) if f.kind == ConformanceFailureKind::Image));
    }
}
