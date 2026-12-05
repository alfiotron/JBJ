//! The whole job: read → find images → resample → rewrite pages → save.
//! Port of `ProcessPDF.doInBackground` (phases 1–4): resize, remove, solid-black lightening
//! (blue-noise holes), black level of masks / indexed images and DeviceGray conversion.
//!
//! Rules kept from the Java tool: fail-fast (if one image fails, no PDF is written) and the
//! output never replaces the input. Work files exist only with Debug on: they go in a
//! `<name>_jbj_debug` folder next to the output and are kept; otherwise everything stays in
//! memory, so there is nothing left to clean up.

use crate::imaging::bluenoise::BlueNoiseMask;
use crate::imaging::resize::{self, Algorithm, DitherMode, Params};
use crate::imaging::tiff;
use crate::log::Log;
use crate::pdf::audit;
use crate::pdf::extract::{self, ExtractError};
use crate::pdf::color::{self, Fill, FillChange};
use crate::pdf::colorspace::GrayTone;
use crate::pdf::conform::{self, ConformanceError, ConformanceFailureKind, ConformancePlan, RemovedDraw, ReplacedImageCheck};
use crate::pdf::geom::Affine;
use crate::pdf::scan::{self, Action, PlacedImage, ScanOptions};
use crate::pdf::write::{self, Edit, EditKind, OwnerChanges, OwnerRef};
use crate::settings::Settings;
use lopdf::{Object, Stream};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

/// Progress for the UI. `percent` follows the Java weights: scan 0–20, images 20–85,
/// rewrite 85–95, save 95–100; with the conformance check: images 20–75, rewrite 75–83,
/// verify 83–96, save 96–100.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub phase: &'static str,
    pub done: usize,
    pub total: usize,
    pub percent: f64,
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub output: String,
    pub output_size: u64,
    pub pages: u32,
    pub resampled: usize,
    pub removed: usize,
    /// Images that could not be read (JBIG2…) and were left as they were.
    pub left_unsupported: usize,
    /// Drawn again from a form already processed (same pixels, same result).
    pub shared: usize,
    /// Images whose solid blacks got the blue-noise holes.
    pub lightened: usize,
    /// Images / masks whose black was set to the mask black level.
    pub recolored: usize,
    /// Images / masks converted to DeviceGray.
    pub device_gray: usize,
    pub debug_dir: Option<String>,
    pub seconds: f64,
    /// Pages left byte-for-byte untouched because they contain an unsupported 1-bit format.
    pub untouched_pages: Vec<u32>,
    /// Pages left byte-for-byte untouched because their content cannot be read (syntax, unknown filter).
    pub unreadable_pages: Vec<u32>,
    /// Draws where `Converti in DeviceGray` was skipped because overprint (`/op` / `/OP`) is active.
    pub overprint_skipped_dg: usize,
    /// 1-bit (or, with `grayscale`, 8-bit gray) inline images (`BI … EI`) left untouched.
    pub inline_images: usize,
    /// Images that automatically fell back from Copydot Toolkit to Mitchell (out-of-range ratio).
    pub copydot_fallbacks: usize,
    /// Bitmaps inside special contexts (Type 3 glyphs, `/SMask`, annotations) left untouched.
    pub special_bitmaps: usize,
    /// K ink percentage (`10..=100`) used for this job's `recolored` note.
    pub black_level_percent: u8,
    /// True when the source PDF contains a digital signature (processed copy will be unsigned).
    pub has_signature: bool,
    /// Pages compared by the conformance check (0 when it is off or nothing changed).
    pub verified_pages: usize,
    /// Pages whose resampled images passed the presence check (0 when the conformance check ran instead).
    pub presence_pages: usize,
    /// Pages with a resampled image the presence check could not verify (to check by hand).
    pub presence_unverified_pages: Vec<u32>,
}

impl Summary {
    /// Something in the PDF was left as it was or could not be checked: pages to look at by hand.
    pub fn has_warnings(&self) -> bool {
        !self.untouched_pages.is_empty()
            || !self.unreadable_pages.is_empty()
            || !self.presence_unverified_pages.is_empty()
            || self.left_unsupported > 0
            || self.inline_images > 0
            || self.special_bitmaps > 0
    }
}

#[derive(Debug)]
pub enum JobError {
    Cancelled,
    /// Short code + detail: "encrypted", "noPages", "open", "unreadablePage", "image",
    /// "rewrite", "write", "sameFile", "noSpace" (detail: "<bytes needed> <bytes free>"),
    /// "tooLarge" (detail: "page <n> image <name>: <what>"),
    /// "conformanceOverlay" / "conformanceImage" (detail: "<page>: <what>"), "conformanceInternal".
    Failed(&'static str, String),
}

impl std::fmt::Display for JobError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JobError::Cancelled => write!(f, "cancelled"),
            JobError::Failed(code, detail) => write!(f, "{code}: {detail}"),
        }
    }
}

pub struct JobInput<'a> {
    pub input: PathBuf,
    pub output: PathBuf,
    pub settings: &'a Settings,
    /// Hot folders: when nothing needs to change, the original is copied byte for byte (no
    /// re-save), so an already conforming PDF reaches OUT exactly as it arrived.
    pub copy_if_unchanged: bool,
}

fn params_for(s: &Settings, img: &PlacedImage, debug: bool) -> Params {
    let valid_page_dpi = img.page_res_x > 0.0 && img.page_res_y > 0.0;
    Params {
        rotation_degrees: img.rotation,
        algorithm: Algorithm::from_setting(&s.algorithm),
        dither_mode: DitherMode::from_setting(&s.dither_mode),
        anti_alias: s.anti_alias,
        anti_alias_max: s.anti_alias_max,
        adaptive_downscale: s.adaptive_downscale,
        black_lift: s.black_lift,
        risk_maps: debug,
        scale: valid_page_dpi.then_some((img.res_x / img.page_res_x, img.res_y / img.page_res_y)),
        source_dpi: (img.res_x > 0.0 && img.res_y > 0.0).then_some((img.res_x, img.res_y)),
        printer_dpi: valid_page_dpi.then_some((img.page_res_x, img.page_res_y)),
        ..Params::default()
    }
}

/// Result of processing one image draw (phase 2, parallel).
struct Processed {
    index: usize,
    resized: bool,
    copydot_fallback: bool,
    /// The new image and, for grayscale, the residue drawn under it.
    main: Stream,
    under: Option<Stream>,
    /// New stencil `/Mask` of `main` (its mask follows its ink), added when rewriting.
    mask: Option<Stream>,
    local: Affine,
    mask_fill: Option<String>,
    fill: Option<FillChange>,
    img_color: ImageColor,
    lightened: bool,
    mask_recolored: bool,
}

enum ProcessImageError {
    Cancelled,
    Unsupported(String),
    Failed(String),
    /// Declared size beyond what JBJ accepts (see [`crate::memory`]).
    TooLarge(String),
}

enum WorkerItem {
    Done(Box<Processed>),
    Unsupported { index: usize, reason: String },
}

/// What phase 2 does with an image draw.
#[derive(Clone, Copy)]
struct Work {
    index: usize,
    resize: bool,
    holes: bool,
    /// Test only: the fault to inject in this image's new pixels.
    fault: Option<Fault>,
}

/// A fault injected on purpose by [`run_with_fault`] (tests of the checks only: the labelled
/// corpus checks that every one is refused before anything is saved).
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    /// New pixels: black and white swapped.
    InvertPixels,
    /// New pixels: rows in reverse order (upside down).
    FlipPixels,
    /// New pixels: all paper.
    BlankPixels,
    /// New pixels: the content moved right by this many pixels inside its box.
    ShiftPixels(u32),
    /// New pixels: a centred square of paper, this fraction of the shorter side.
    CoverPatch(f64),
    /// The new draw moved on the page by (dx, dy) pt, the plan left as it was (a writer slip).
    ShiftDraw(f64, f64),
    /// The new draw not written at all.
    DropDraw,
    /// An opaque white box painted over the new draw at the end of its page (a z-order slip).
    CoverDraw,
    /// New pixels: the lower half all paper (a truncated decode, a lost strip).
    BlankHalf,
    /// As [`Fault::BlankPixels`], on the smallest resampled bitmap of the page.
    BlankSmallest,
}

/// Key tagging a new image with the original it replaces (`[num gen]`), until renumbering.
const ORIG_MARK: &[u8] = b"JBJOrigMark";

/// Test fault [`Fault::CoverDraw`]: one more content stream at the end of the page, painting
/// opaque white over the bounding box of the draw (default user space of the page).
fn cover_draw(doc: &mut lopdf::Document, img: &PlacedImage) -> Result<(), String> {
    let r = crate::pdf::geom::Rect::placed(Affine::from_array(img.matrix));
    let ops = format!("q 1 g {} {} {} {} re f Q", r.min_x, r.min_y, r.max_x - r.min_x, r.max_y - r.min_y);
    let sid = doc.add_object(lopdf::Stream::new(lopdf::Dictionary::new(), ops.into_bytes()));
    // the objects may have been renumbered since the scan: find the page by its number
    let page_id = *doc.get_pages().get(&img.page).ok_or("page not found")?;
    let page = doc.get_dictionary_mut(page_id).map_err(|e| e.to_string())?;
    let mut contents = match page.get(b"Contents") {
        Ok(Object::Array(a)) => a.clone(),
        Ok(o) => vec![o.clone()],
        Err(_) => Vec::new(),
    };
    contents.push(Object::Reference(sid));
    page.set("Contents", contents);
    Ok(())
}

/// Where [`run_with_fault`] injects its fault: the largest resampled 1-bit image of `page`.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct FaultAt {
    pub page: u32,
    pub fault: Fault,
}

impl Fault {
    fn on_pixels(self, bm: &mut tiff::Bitmap) {
        let (w, h) = (bm.width, bm.height);
        let bpr = tiff::Bitmap::bytes_per_row(w);
        match self {
            Fault::InvertPixels => bm.data.iter_mut().for_each(|b| *b = !*b),
            Fault::FlipPixels => {
                for y in 0..h as usize / 2 {
                    let (a, b) = (y * bpr, (h as usize - 1 - y) * bpr);
                    for i in 0..bpr {
                        bm.data.swap(a + i, b + i);
                    }
                }
            }
            Fault::BlankPixels | Fault::BlankSmallest => bm.data = tiff::Bitmap::blank(w, h, bm.photometric).data,
            Fault::BlankHalf => {
                let blank = tiff::Bitmap::blank(w, h, bm.photometric).data;
                let from = (h as usize / 2) * bpr;
                bm.data[from..].copy_from_slice(&blank[from..]);
            }
            Fault::ShiftPixels(n) => {
                let old = bm.clone();
                for y in 0..h {
                    for x in 0..w {
                        let black = x >= n && old.is_black(x - n, y);
                        bm.set_black(x, y, black);
                    }
                }
            }
            Fault::CoverPatch(f) => {
                let side = ((w.min(h) as f64) * f.clamp(0.0, 1.0)) as u32;
                let (x0, y0) = ((w - side) / 2, (h - side) / 2);
                for y in y0..y0 + side {
                    for x in x0..x0 + side {
                        bm.set_black(x, y, false);
                    }
                }
            }
            Fault::ShiftDraw(..) | Fault::DropDraw | Fault::CoverDraw => {}
        }
    }
}

/// Colour changes requested for an image (Java updateOwnerResources / rewriteOwnerTokens rules).
#[derive(Clone, Copy, Debug, PartialEq)]
enum ImageColor {
    None,
    /// Non-stencil: /ColorSpace DeviceGray with this black level in /Decode.
    DeviceGray(f32),
    /// Non-stencil Indexed: pure-black lookup entries take this level.
    RecolorIndexed(f32),
}

fn color_plan(img: &PlacedImage, s: &Settings) -> (ImageColor, Option<FillChange>) {
    if img.uncolored_pattern {
        return (ImageColor::None, None);
    }
    let level = s.mask_black_level;
    // "Inchiostro K", independent of the blue-noise holes: both can apply to the same image
    let recolor = s.rewrites_black() && img.needs_black_change;
    let dg = s.device_gray && img.needs_device_gray;
    if img.is_stencil {
        let fill = if dg {
            Some(FillChange::DeviceGray(if recolor { level } else { 1.0 }))
        } else if recolor {
            Some(FillChange::Recolor(level))
        } else {
            None
        };
        (ImageColor::None, fill)
    } else if dg {
        // DeviceGray is inverted: K 100 % → gray 0, K 85 % → gray 0.15 (in /Decode)
        (ImageColor::DeviceGray(if recolor { level } else { 1.0 }), None)
    } else if recolor && img.bitmap {
        (ImageColor::RecolorIndexed(level), None)
    } else {
        (ImageColor::None, None)
    }
}

enum OwnerItem {
    Remove,
    Replace(Box<Processed>),
    Fill(FillChange),
    /// Draw a colour variant of a shared image instead: `variant` indexes the job's colour
    /// variants, each written once and referenced by every draw that uses it.
    SwapXObject { variant: usize, img_color: ImageColor },
}

enum OwnerEntry {
    Image(usize, OwnerItem),
    SwapForm { name: String, occurrence: u32, target: lopdf::ObjectId },
    SwapPattern { name: String, target: lopdf::ObjectId },
}

#[derive(Clone, Debug, PartialEq)]
enum ImageActionSig {
    Remove,
    Resize {
        xobject_id: Option<lopdf::ObjectId>,
        resize_w: u32,
        resize_h: u32,
        page_res_x_milli: i64,
        page_res_y_milli: i64,
        res_x_milli: i64,
        res_y_milli: i64,
        rot_micro: i64,
        geom_key: [i64; 6],
        holes: bool,
        img_color: ImageColor,
        fill: Option<FillChange>,
        color_resources: Option<lopdf::Dictionary>,
        active_overprint: bool,
    },
    Holes {
        xobject_id: Option<lopdf::ObjectId>,
        page_res_x_milli: i64,
        page_res_y_milli: i64,
        img_color: ImageColor,
        fill: Option<FillChange>,
        color_resources: Option<lopdf::Dictionary>,
        recolor_mask: bool,
        active_overprint: bool,
    },
    InPlaceColor {
        xobject_id: Option<lopdf::ObjectId>,
        img_color: ImageColor,
        fill: Option<FillChange>,
        color_resources: Option<lopdf::Dictionary>,
        active_overprint: bool,
    },
}

fn image_action_sig(img: &PlacedImage, s: &Settings, has_mask: bool) -> Option<ImageActionSig> {
    if img.page_untouched || img.unsupported.is_some() {
        return None;
    }
    let holes = has_mask && s.lighten_solid_blacks && s.black_coverage < 1.0 && img.needs_black_change && img.holes_ok;
    let recolor_gray_mask = !img.bitmap && s.rewrites_black() && img.needs_black_change;
    let active_overprint = !img.bitmap && img.active_overprint;
    let (img_color, fill) = color_plan(img, s);
    let page_res_x_milli = (img.page_res_x * 1000.0).round() as i64;
    let page_res_y_milli = (img.page_res_y * 1000.0).round() as i64;
    match img.action {
        Action::Remove => Some(ImageActionSig::Remove),
        Action::Resize => {
            let geom_arr = if img.rotation.abs() <= 0.001 {
                placement(img, img.resize_w, img.resize_h).to_array()
            } else {
                [
                    img.matrix[0],
                    img.matrix[1],
                    img.matrix[2],
                    img.matrix[3],
                    f64::from(u8::from(img.reflection_x)),
                    f64::from(u8::from(img.reflection_y)),
                ]
            };
            Some(ImageActionSig::Resize {
                xobject_id: img.xobject_id,
                resize_w: img.resize_w,
                resize_h: img.resize_h,
                page_res_x_milli,
                page_res_y_milli,
                res_x_milli: (img.res_x * 1000.0).round() as i64,
                res_y_milli: (img.res_y * 1000.0).round() as i64,
                rot_micro: (img.rotation * 1_000_000.0).round() as i64,
                geom_key: geom_arr.map(|v| (v * 100_000.0).round() as i64),
                holes,
                img_color,
                fill,
                color_resources: img.color_resources.clone(),
                active_overprint,
            })
        }
        _ if holes || recolor_gray_mask => Some(ImageActionSig::Holes {
            xobject_id: img.xobject_id,
            page_res_x_milli,
            page_res_y_milli,
            img_color,
            fill,
            color_resources: img.color_resources.clone(),
            recolor_mask: recolor_gray_mask,
            active_overprint,
        }),
        _ if (img_color, fill) != (ImageColor::None, None) => Some(ImageActionSig::InPlaceColor {
            xobject_id: img.xobject_id,
            img_color,
            fill,
            color_resources: img.color_resources.clone(),
            active_overprint,
        }),
        _ => None,
    }
}

impl ImageActionSig {
    /// True when the draw changes a stencil fill, which depends on the fill in force.
    fn changes_fill(&self) -> bool {
        match self {
            ImageActionSig::Remove => false,
            ImageActionSig::Resize { fill, .. } | ImageActionSig::Holes { fill, .. } | ImageActionSig::InPlaceColor { fill, .. } => fill.is_some(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct FormVariantSig {
    direct_sigs: Vec<((String, u32), ImageActionSig)>,
    child_swaps: Vec<((String, u32, bool), lopdf::ObjectId)>,
    inherited_res: Option<lopdf::Dictionary>,
    /// Caller's fill, when a stencil fill inside the form is changed: invocations with a
    /// black fill and with a coloured one need different streams.
    entry_fill: Option<Fill>,
}

impl FormVariantSig {
    fn is_empty(&self) -> bool {
        self.direct_sigs.is_empty() && self.child_swaps.is_empty()
    }
}

struct FormResolution {
    effective_owner: Vec<OwnerRef>,
    form_swaps: Vec<(OwnerRef, String, u32, lopdf::ObjectId, bool)>,
    form_depth: HashMap<lopdf::ObjectId, usize>,
    form_fallbacks: HashMap<lopdf::ObjectId, Option<lopdf::Dictionary>>,
    /// Fill in force when each rewritten form starts (that of its invocations).
    form_entry_fill: HashMap<lopdf::ObjectId, Fill>,
    /// Original forms split into variant clones (their invocations do not all get the same edits).
    cloned_forms: HashSet<lopdf::ObjectId>,
}

/// Resolves shared and nested Form XObjects and Tiling Patterns bottom-up so compatible draws
/// share one stream while incompatible scales, rotations, removals, or implicit referrers get
/// separate clones.
fn resolve_form_variants(
    doc: &mut lopdf::Document,
    result: &scan::ScanResult,
    s: &Settings,
    has_mask: bool,
    log: &Log,
) -> Result<FormResolution, JobError> {
    type DirectSigs = Vec<((String, u32), ImageActionSig)>;
    type ChildSwaps = Vec<((String, u32, bool), lopdf::ObjectId)>;
    let mut direct_by_owner: HashMap<String, DirectSigs> = HashMap::new();
    for img in &result.images {
        if img.owner_id.is_some() && !img.page_untouched {
            if let Some(sig) = image_action_sig(img, s, has_mask) {
                direct_by_owner.entry(img.owner_key.clone()).or_default().push(((img.name_in_owner.clone(), img.occurrence), sig));
            }
        }
    }

    // Resolve each object once at its deepest nesting level in the DAG so callers at lower
    // depths always receive all child swaps and see every sibling variant.
    let mut owner_max_depth: HashMap<lopdf::ObjectId, usize> = HashMap::new();
    for inv in &result.form_invocations {
        owner_max_depth.entry(inv.form_id).and_modify(|prev| *prev = (*prev).max(inv.depth)).or_insert(inv.depth);
    }
    let max_depth = owner_max_depth.values().copied().max().unwrap_or(0);
    let mut pending_child_swaps: HashMap<String, ChildSwaps> = HashMap::new();
    let mut assigned_form_by_inv: HashMap<String, lopdf::ObjectId> = HashMap::new();
    let mut form_swaps: Vec<(OwnerRef, String, u32, lopdf::ObjectId, bool)> = Vec::new();
    let mut form_depth: HashMap<lopdf::ObjectId, usize> = HashMap::new();
    let mut form_fallbacks: HashMap<lopdf::ObjectId, Option<lopdf::Dictionary>> = HashMap::new();
    let mut form_entry_fill: HashMap<lopdf::ObjectId, Fill> = HashMap::new();
    let mut cloned_forms: HashSet<lopdf::ObjectId> = HashSet::new();

    for d in (1..=max_depth).rev() {
        let mut by_form: Vec<(lopdf::ObjectId, Vec<&scan::FormInvocation>)> = Vec::new();
        let mut idx_by_form: HashMap<lopdf::ObjectId, usize> = HashMap::new();
        for inv in result.form_invocations.iter().filter(|f| owner_max_depth.get(&f.form_id).copied() == Some(d)) {
            if let Some(&idx) = idx_by_form.get(&inv.form_id) {
                by_form[idx].1.push(inv);
            } else {
                idx_by_form.insert(inv.form_id, by_form.len());
                by_form.push((inv.form_id, vec![inv]));
            }
        }

        for (form_id, invs) in by_form {
            let mut variants: Vec<(FormVariantSig, Vec<&scan::FormInvocation>)> = Vec::new();
            for inv in invs {
                let mut direct_sigs = direct_by_owner.remove(&inv.key).unwrap_or_default();
                direct_sigs.sort_by(|a, b| a.0.cmp(&b.0));
                let mut child_swaps = pending_child_swaps.remove(&inv.key).unwrap_or_default();
                child_swaps.sort_by(|a, b| a.0.cmp(&b.0));
                let inherited_res = if direct_sigs.is_empty() && child_swaps.is_empty() {
                    None
                } else {
                    inv.inherited_resources.clone()
                };
                let entry_fill = direct_sigs.iter().any(|(_, sig)| sig.changes_fill()).then(|| inv.entry_fill.clone());
                let sig = FormVariantSig { direct_sigs, child_swaps, inherited_res, entry_fill };
                if let Some((_, list)) = variants.iter_mut().find(|(v_sig, _)| v_sig == &sig) {
                    list.push(inv);
                } else {
                    variants.push((sig, vec![inv]));
                }
            }

            if variants.len() == 1 && variants[0].0.is_empty() {
                form_depth.insert(form_id, d);
                for inv in &variants[0].1 {
                    assigned_form_by_inv.insert(inv.key.clone(), form_id);
                }
                continue;
            }

            let empty_idx = variants.iter().position(|(sig, _)| sig.is_empty());
            let in_place_idx = if empty_idx.is_some() {
                empty_idx
            } else if !result.untouched_forms.contains(&form_id) && !write::form_has_implicit_referrers(doc, form_id) {
                Some(0)
            } else {
                None
            };

            let needs_clone = variants.iter().enumerate().any(|(idx, _)| Some(idx) != in_place_idx);
            if needs_clone {
                cloned_forms.insert(form_id);
            }
            let orig_stream = if needs_clone {
                Some(doc.get_object(form_id).and_then(|o| o.as_stream()).map_err(|e| JobError::Failed("rewrite", e.to_string()))?.clone())
            } else {
                None
            };

            if variants.len() > 1 || in_place_idx.is_none() {
                log.detail(&format!("shared form {form_id:?}: {} variant(s), in_place={}", variants.len(), in_place_idx.is_some()));
            }

            for (v_idx, (sig, v_invs)) in variants.into_iter().enumerate() {
                let target_id = if Some(v_idx) == in_place_idx {
                    form_id
                } else {
                    doc.add_object(orig_stream.as_ref().expect("orig stream").clone())
                };
                form_depth.entry(target_id).and_modify(|prev| *prev = (*prev).max(d)).or_insert(d);
                let first_inv = v_invs[0];
                let fallback = first_inv.inherited_resources.clone().or_else(|| {
                    doc.get_page_resources(first_inv.page_id)
                        .ok()
                        .and_then(|(d, ids)| d.cloned().or_else(|| ids.first().and_then(|pid| doc.get_dictionary(*pid).ok()).cloned()))
                });
                form_fallbacks.entry(target_id).or_insert(fallback);
                form_entry_fill.entry(target_id).or_insert_with(|| first_inv.entry_fill.clone());

                for ((child_name, child_occ, child_is_pattern), child_target) in sig.child_swaps {
                    form_swaps.push((OwnerRef::Form(target_id), child_name, child_occ, child_target, child_is_pattern));
                }

                for inv in v_invs {
                    assigned_form_by_inv.insert(inv.key.clone(), target_id);
                    if target_id != form_id {
                        if inv.depth == 1 {
                            form_swaps.push((OwnerRef::Page(inv.page_id), inv.name_in_parent.clone(), inv.occurrence_in_parent, target_id, inv.is_pattern));
                        } else {
                            pending_child_swaps
                                .entry(inv.parent_key.clone())
                                .or_default()
                                .push(((inv.name_in_parent.clone(), inv.occurrence_in_parent, inv.is_pattern), target_id));
                        }
                    }
                }
            }
        }
    }

    let effective_owner = result
        .images
        .iter()
        .map(|img| match img.owner_id {
            Some(orig) => OwnerRef::Form(assigned_form_by_inv.get(&img.owner_key).copied().unwrap_or(orig)),
            None => OwnerRef::Page(img.page_id),
        })
        .collect();

    Ok(FormResolution { effective_owner, form_swaps, form_depth, form_fallbacks, form_entry_fill, cloned_forms })
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

pub fn run(job: JobInput, cancel: &AtomicBool, log: &Log, progress: &(dyn Fn(Progress) + Sync)) -> Result<Summary, JobError> {
    run_inner(job, None, cancel, log, progress)
}

/// [`run`] with one fault injected (tests of the checks only).
#[doc(hidden)]
pub fn run_with_fault(job: JobInput, fault: FaultAt, cancel: &AtomicBool, log: &Log, progress: &(dyn Fn(Progress) + Sync)) -> Result<Summary, JobError> {
    run_inner(job, Some(fault), cancel, log, progress)
}

fn run_inner(job: JobInput, fault: Option<FaultAt>, cancel: &AtomicBool, log: &Log, progress: &(dyn Fn(Progress) + Sync)) -> Result<Summary, JobError> {
    let t0 = Instant::now();
    let s = job.settings;
    let debug = s.debug;
    let check = || if cancel.load(Ordering::Relaxed) { Err(JobError::Cancelled) } else { Ok(()) };
    if same_file(&job.input, &job.output) {
        return Err(JobError::Failed("sameFile", job.output.display().to_string()));
    }
    let printer = &s.printers[s.selected_printer];
    // free space: require at least a small margin upfront; exact size is checked before saving
    let out_dir = job.output.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    // the output is about as large as the input (the exact estimate comes before the save):
    // a full disk is found now, not after all the work
    let input_len = std::fs::metadata(&job.input).map(|m| m.len()).unwrap_or(0);
    let output_need = input_len + input_len / 10 + (4 << 20);
    check_space(out_dir, output_need)?;
    log.line(&format!(
        "JOB start  {}  → {}  printer «{}» {}×{} dpi  algorithm {} dithering {} debug {}",
        job.input.display(),
        job.output.display(),
        printer.name,
        printer.x,
        printer.y,
        s.algorithm,
        s.dither_mode,
        debug
    ));

    // ── 1. read ──
    progress(Progress { phase: "read", done: 0, total: 1, percent: 0.0 });
    let mut doc = scan::load(&job.input).map_err(|e| match e {
        scan::ScanError::Encrypted => JobError::Failed("encrypted", String::new()),
        scan::ScanError::NoPages => JobError::Failed("noPages", String::new()),
        scan::ScanError::Open(d) => JobError::Failed("open", d),
        scan::ScanError::UnreadablePage { page, detail } => {
            JobError::Failed(if scan::is_too_large(&detail) { "tooLarge" } else { "unreadablePage" }, format!("{page}: {detail}"))
        }
        scan::ScanError::Cancelled => JobError::Cancelled,
    })?;
    check()?;
    // the checks before saving (conformance check, or the presence check when it is off) need
    // the original as it is now: a skeleton and the place of every stream in the file, instead
    // of loading the file a second time later
    let mut orig_index = match crate::pdf::original::OriginalIndex::build(&doc, &job.input) {
        Ok(i) => Some(i),
        Err(e) => {
            log.line(&format!("checks before saving: the original will be loaded again if needed ({e})"));
            None
        }
    };

    // ── 1b. find images (scan) ──
    let opts = ScanOptions::from_settings(s);
    let result = scan::scan_cancellable(&doc, &opts, cancel, |page, total| {
        progress(Progress { phase: "find", done: page as usize, total: total as usize, percent: 20.0 * page as f64 / total.max(1) as f64 });
    })
    .map_err(|e| match e {
        scan::ScanError::Cancelled => JobError::Cancelled,
        scan::ScanError::UnreadablePage { page, detail } => {
            JobError::Failed(if scan::is_too_large(&detail) { "tooLarge" } else { "unreadablePage" }, format!("{page}: {detail}"))
        }
        other => JobError::Failed("open", other.to_string()),
    })?;
    check()?;
    log.line(&format!(
        "scan: {} pages, {} image draws, {} need an action (resize {}, remove {}, lighten-only {}, devicegray-only {}), {} unsupported, untouched pages {:?}, overprint-skipped DeviceGray {}",
        result.pages,
        result.images_seen,
        result.images.len(),
        result.counts.resize,
        result.counts.remove,
        result.counts.lighten_only,
        result.counts.device_gray_only,
        result.unsupported,
        result.untouched_pages,
        result.overprint_skipped_dg
    ));
    let conform_on = s.conformance_check;
    // the plan of what changed feeds the conformance check or, when it is off, the presence check
    let plan_on = true;
    // progress weights (see `Progress`)
    let (resample_span, rewrite_from, rewrite_span, save_from) = if conform_on { (55.0, 75.0, 8.0, 96.0) } else { (62.0, 82.0, 8.0, 96.0) };

    // ── decide what is processed now ──
    let mut summary = Summary {
        pages: result.pages,
        untouched_pages: result.untouched_pages.clone(),
        unreadable_pages: result.unreadable_pages.clone(),
        overprint_skipped_dg: result.overprint_skipped_dg as usize,
        inline_images: result.inline_images as usize,
        special_bitmaps: result.special_bitmaps as usize,
        black_level_percent: (s.mask_black_level.clamp(0.0, 1.0) * 100.0).round() as u8,
        has_signature: result.has_signature,
        ..Default::default()
    };
    if !summary.untouched_pages.is_empty() {
        log.line(&format!(
            "pages left byte-for-byte untouched (unsupported 1-bit {}): {:?}",
            result.untouched_formats.join(", "),
            summary.untouched_pages
        ));
    }
    for d in &result.unreadable_details {
        log.line(&format!("content that cannot be read, page left byte-for-byte untouched: {d}"));
    }
    if summary.overprint_skipped_dg > 0 {
        log.line(&format!("overprint protection: DeviceGray skipped on {} draw(s)", summary.overprint_skipped_dg));
    }
    if result.calibrated_gray_overprint > 0 {
        log.line(&format!("calibrated gray (CalGray / ICC) in overprint left as it is, line art not split: {} draw(s)", result.calibrated_gray_overprint));
    }
    if result.icc_curve_skipped_dg > 0 {
        log.line(&format!("DeviceGray skipped, ICC gray tone curve unreadable: {} draw(s)", result.icc_curve_skipped_dg));
    }
    if summary.inline_images > 0 {
        log.line(&format!("inline images left as they are: {} (BI ... EI)", summary.inline_images));
    }
    if summary.special_bitmaps > 0 {
        log.line(&format!("special-context bitmaps left as they are (Type 3 / SMask / annotations): {}", summary.special_bitmaps));
    }
    if summary.has_signature {
        log.line("note: source PDF contains a digital signature (processed copy will be unsigned)");
    }
    let coverage = s.black_coverage;
    let wants_holes = |img: &PlacedImage| !img.page_untouched && s.lighten_solid_blacks && coverage < 1.0 && img.needs_black_change && img.holes_ok;
    let same_dpi = (printer.x - printer.y).abs() <= 1e-6;
    let need_normal_mask = result
        .images
        .iter()
        .any(|i| i.action != Action::Remove && wants_holes(i) && (same_dpi || (i.page_res_x - printer.x).abs() <= 1e-6));
    let need_swapped_mask = !same_dpi
        && result
            .images
            .iter()
            .any(|i| i.action != Action::Remove && wants_holes(i) && (i.page_res_x - printer.y).abs() <= 1e-6);
    let mk_mask = |dx: f64, dy: f64| -> BlueNoiseMask {
        let t = Instant::now();
        let m = BlueNoiseMask::new(dx, dy, coverage.max(0.01), s.black_relief_edge_keep_pixels, s.black_relief_min_solid_area_pixels, s.solid_black_threshold);
        log.line(&format!("blue-noise mask ({dx}×{dy}) ready in {:.1}s (coverage {:.0} %)", t.elapsed().as_secs_f64(), coverage * 100.0));
        m
    };
    let mask: Option<BlueNoiseMask> = need_normal_mask.then(|| mk_mask(printer.x, printer.y));
    let rotated_mask: Option<BlueNoiseMask> = need_swapped_mask.then(|| mk_mask(printer.y, printer.x));
    let has_any_mask = mask.is_some() || rotated_mask.is_some();

    let untouched_snapshots = snapshot_untouched_pages(&doc, &result)?;
    let FormResolution { effective_owner, form_swaps, form_depth, form_fallbacks, form_entry_fill, cloned_forms } =
        resolve_form_variants(&mut doc, &result, s, has_any_mask, log)?;
    let images = result.images;
    let untouched_page_ids = result.untouched_page_ids;
    let untouched_xobjects = result.untouched_xobjects;
    let untouched_forms = result.untouched_forms;
    let verified_candidates = result.verified_candidates;

    let mut work: Vec<Work> = Vec::new();
    let mut to_remove: Vec<usize> = Vec::new();
    let mut in_place: Vec<usize> = Vec::new();
    // a form drawn several times is changed once: the image inside it is the same stream
    let mut done_keys: HashSet<(OwnerRef, String, u32)> = HashSet::new();
    for (i, img) in images.iter().enumerate() {
        if img.page_untouched {
            if img.unsupported.is_some() {
                summary.left_unsupported += 1;
            }
            continue;
        }
        if !done_keys.insert((effective_owner[i], img.name_in_owner.clone(), img.occurrence)) {
            summary.shared += 1;
            continue;
        }
        let holes = has_any_mask && wants_holes(img);
        let recolor_gray_mask = !img.bitmap && s.rewrites_black() && img.needs_black_change;
        match img.action {
            Action::Remove => to_remove.push(i),
            Action::Resize if img.unsupported.is_none() => work.push(Work { index: i, resize: true, holes, fault: None }),
            _ => {
                if let Some(f) = &img.unsupported {
                    summary.left_unsupported += 1;
                    log.line(&format!("p.{} {}: pixels left as they are ({f} not supported yet)", img.page, img.object_name));
                } else if holes || recolor_gray_mask {
                    work.push(Work { index: i, resize: false, holes, fault: None });
                } else if color_plan(img, s) != (ImageColor::None, None) {
                    in_place.push(i);
                }
            }
        }
    }

    // test only: the fault goes to the largest resampled bitmap of its page
    let fault_target: Option<(usize, Fault)> = fault.and_then(|f| {
        let candidates = work.iter().filter(|w| w.resize && images[w.index].bitmap && images[w.index].page == f.page);
        let size = |w: &&Work| u64::from(images[w.index].resize_w) * u64::from(images[w.index].resize_h);
        let pick = if f.fault == Fault::BlankSmallest { candidates.min_by_key(size) } else { candidates.max_by_key(size) };
        pick.map(|w| (w.index, f.fault))
    });
    if let Some((i, f)) = fault_target {
        log.line(&format!("TEST FAULT {f:?} on p.{} {}", images[i].page, images[i].object_name));
        if let Some(w) = work.iter_mut().find(|w| w.index == i) {
            w.fault = Some(f);
        }
    } else if let Some(f) = fault {
        return Err(JobError::Failed("image", format!("test fault: no resampled bitmap on page {}", f.page)));
    }
    // Verify all supported non-work candidate images (already_ok, in_place, DeviceGrayOnly, or on untouched pages)
    // so any truncated/corrupt image blocks the prepress job before writing anything.
    let work_xobjects: HashSet<lopdf::ObjectId> = work.iter().filter_map(|w| images[w.index].xobject_id).collect();
    let mut verified_ids = work_xobjects;
    for (page, name, oid, is_bitmap, is_stencil, resolved_cs, color_resources) in verified_candidates {
        check()?;
        if !verified_ids.insert(oid) {
            continue;
        }
        let st = doc
            .get_object(oid)
            .and_then(|o| o.as_stream())
            .map_err(|e| JobError::Failed("image", format!("page {page} image {name}: {e}")))?;
        match extract::verify_image_stream(&doc, st, is_bitmap, is_stencil, resolved_cs.as_ref(), color_resources.as_ref(), Some(cancel)) {
            Err(extract::ExtractError::Damaged(e)) => return Err(JobError::Failed("image", format!("page {page} image {name}: {e}"))),
            Err(e @ extract::ExtractError::TooLarge(_)) => return Err(JobError::Failed("tooLarge", format!("page {page} image {name}: {e}"))),
            _ => {}
        }
    }

    // nothing to change: the original goes out as it is (hot folders), not saved again
    if job.copy_if_unchanged && work.is_empty() && to_remove.is_empty() && in_place.is_empty() && form_swaps.is_empty() && cloned_forms.is_empty() {
        if ends_with_eof(&job.input).unwrap_or(false) {
            drop(doc);
            drop(orig_index);
            progress(Progress { phase: "save", done: 0, total: 1, percent: save_from });
            check_space(out_dir, input_len + (1 << 20))?;
            copy_unchanged(&job.input, &job.output, cancel)?;
            progress(Progress { phase: "save", done: 1, total: 1, percent: 100.0 });
            summary.output = job.output.display().to_string();
            summary.output_size = std::fs::metadata(&job.output).map(|m| m.len()).unwrap_or(0);
            summary.seconds = t0.elapsed().as_secs_f64();
            log.line(&format!(
                "JOB done in {:.1}s: nothing to change, original copied byte for byte ({} unsupported left) → {} ({} bytes)",
                summary.seconds, summary.left_unsupported, summary.output, summary.output_size
            ));
            return Ok(summary);
        }
        log.line("nothing to change, but the original does not end with %%EOF: saved again instead of copied");
    }

    let debug_dir = if debug {
        let stem = job.output.file_stem().map(|x| sanitize_debug_component(&x.to_string_lossy(), "jbj")).unwrap_or_else(|| "jbj".into());
        let dir = job.output.with_file_name(format!("{stem}_jbj_debug"));
        std::fs::create_dir_all(&dir).map_err(|e| JobError::Failed("write", format!("{}: {e}", dir.display())))?;
        clean_stale_debug_tiffs(&dir, log);
        log.line(&format!("debug folder: {}", dir.display()));
        Some(dir)
    } else {
        None
    };

    // Debug files (input / output TIFFs, grayscale residues) next to the output, before any work
    if debug {
        let debug_bytes: u64 = work
            .iter()
            .map(|w| {
                let img = &images[w.index];
                let packed = |x: u32, y: u32| u64::from(x).div_ceil(8) * u64::from(y);
                let (dw, dh) = if w.resize { (img.resize_w, img.resize_h) } else { (img.pixel_width, img.pixel_height) };
                let gray = if img.bitmap { 0 } else { u64::from(img.pixel_width) * u64::from(img.pixel_height) * 2 };
                packed(img.pixel_width, img.pixel_height) + packed(dw, dh) + gray + 4096
            })
            .sum();
        check_space(out_dir, output_need + debug_bytes)?;
    }

    // ── 2. resample / lighten (parallel, memory-bounded batches, fail-fast) ──
    let total = work.len();
    let finished = AtomicUsize::new(0);
    progress(Progress { phase: "resample", done: 0, total, percent: 20.0 });
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| JobError::Failed("image", e.to_string()))?;
    let doc_ref = &doc;
    let mask_ref = mask.as_ref();
    let rot_mask_ref = rotated_mask.as_ref();
    // Memory: each image's peak need is estimated from the sizes the scan measured, before any
    // pixel is decoded. One image over the budget stops the job with a message (instead of a
    // failed allocation, which aborts the app); the images resampled together stay within it.
    let budget = crate::memory::engine_budget();
    let needs: Vec<u64> = work.iter().map(|w| work_bytes(&images[w.index], w, s)).collect();
    if let Some((i, &need)) = needs.iter().enumerate().find(|&(_, &n)| n > budget) {
        let img = &images[work[i].index];
        return Err(JobError::Failed(
            "tooLarge",
            format!(
                "page {} image {}: {}×{} → {}×{} px needs about {} MB, {} MB available",
                img.page,
                img.object_name,
                img.pixel_width,
                img.pixel_height,
                img.resize_w,
                img.resize_h,
                need >> 20,
                budget >> 20
            ),
        ));
    }
    log.detail(&format!("memory: engine budget {} MB, largest image {} MB", budget >> 20, needs.iter().max().copied().unwrap_or(0) >> 20));
    let mut worker_items: Vec<WorkerItem> = Vec::with_capacity(total);
    let mut pos = 0;
    while pos < work.len() {
        check()?;
        // up to 16 images per batch, together within the budget (all may run at once)
        let mut end = pos + 1;
        let mut sum = needs[pos];
        while end < work.len() && end - pos < 16 && sum + needs[end] <= budget {
            sum += needs[end];
            end += 1;
        }
        let chunk_items: Vec<WorkerItem> = pool.install(|| {
            work[pos..end]
                .par_iter()
                .map(|w| -> Result<WorkerItem, JobError> {
                    check()?;
                    let img = &images[w.index];
                    let img_mask = if !same_dpi && (img.page_res_x - printer.y).abs() <= 1e-6 {
                        rot_mask_ref.or(mask_ref)
                    } else {
                        mask_ref
                    };
                    let item = match process_image(doc_ref, img, s, *w, img_mask, debug_dir.as_deref(), cancel, log) {
                        Ok(out) => WorkerItem::Done(Box::new(Processed { index: w.index, resized: w.resize, ..out })),
                        Err(ProcessImageError::Cancelled) => return Err(JobError::Cancelled),
                        Err(ProcessImageError::Unsupported(reason)) => WorkerItem::Unsupported { index: w.index, reason },
                        Err(ProcessImageError::TooLarge(e)) => {
                            return Err(JobError::Failed("tooLarge", format!("page {} image {}: {e}", img.page, img.object_name)));
                        }
                        Err(ProcessImageError::Failed(e)) => {
                            return Err(JobError::Failed("image", format!("page {} image {}: {e}", img.page, img.object_name)));
                        }
                    };
                    let n = finished.fetch_add(1, Ordering::Relaxed) + 1;
                    progress(Progress { phase: "resample", done: n, total, percent: 20.0 + resample_span * n as f64 / total.max(1) as f64 });
                    Ok(item)
                })
                .collect::<Result<Vec<_>, _>>()
        })?;
        worker_items.extend(chunk_items);
        pos = end;
    }
    check()?;
    let mut processed: Vec<Processed> = Vec::with_capacity(worker_items.len());
    for item in worker_items {
        match item {
            WorkerItem::Done(p) => processed.push(*p),
            WorkerItem::Unsupported { index, reason } => {
                let img = &images[index];
                if img.bitmap {
                    return Err(JobError::Failed("image", format!("page {} image {}: unsupported ({reason})", img.page, img.object_name)));
                }
                summary.left_unsupported += 1;
                log.line(&format!("p.{} {}: pixels left as they are ({reason} not supported yet)", img.page, img.object_name));
            }
        }
    }
    summary.resampled = processed.iter().filter(|p| p.resized).count();
    summary.lightened = processed.iter().filter(|p| p.lightened).count();
    summary.copydot_fallbacks = processed.iter().filter(|p| p.copydot_fallback).count();

    // ── 3a. colour changes that need no new pixels (image dictionaries changed in place, or cloned if shared) ──
    let mut by_owner: HashMap<OwnerRef, Vec<OwnerEntry>> = HashMap::new();
    let mut order: Vec<OwnerRef> = Vec::new();
    let mut push = |o: OwnerRef, entry: OwnerEntry, by_owner: &mut HashMap<OwnerRef, Vec<OwnerEntry>>| {
        if !by_owner.contains_key(&o) {
            order.push(o);
        }
        by_owner.entry(o).or_default().push(entry);
    };
    let mut group_idx_by_id: HashMap<lopdf::ObjectId, usize> = HashMap::new();
    let mut groups: Vec<(lopdf::ObjectId, Vec<usize>)> = Vec::new();
    for &i in &in_place {
        let img = &images[i];
        let (img_color, fill) = color_plan(img, s);
        if let Some(f) = fill {
            push(effective_owner[i], OwnerEntry::Image(i, OwnerItem::Fill(f)), &mut by_owner);
        }
        if img_color == ImageColor::None {
            continue;
        }
        let Some(id) = img.xobject_id else { continue };
        if let Some(&g) = group_idx_by_id.get(&id) {
            groups[g].1.push(i);
        } else {
            group_idx_by_id.insert(id, groups.len());
            groups.push((id, vec![i]));
        }
    }
    // colour variants of shared images (K value, DeviceGray): computed once per distinct change
    // and written once, whatever the number of pages drawing them
    let mut color_variants: Vec<Option<Stream>> = Vec::new();
    let mut variant_ids: Vec<Option<lopdf::ObjectId>> = Vec::new();
    if !groups.is_empty() {
        let implicit_drawers = write::has_implicit_drawers(&doc);
        let replaced_or_removed: HashSet<(OwnerRef, String, u32)> = processed
            .iter()
            .map(|p| p.index)
            .chain(to_remove.iter().copied())
            .map(|idx| (effective_owner[idx], images[idx].name_in_owner.clone(), images[idx].occurrence))
            .collect();
        let mut untouched_in_images: HashSet<lopdf::ObjectId> = HashSet::new();
        let mut expected_by_id: HashMap<lopdf::ObjectId, (ImageColor, u8)> = HashMap::new();
        let mut conflicting_shared: HashSet<lopdf::ObjectId> = HashSet::new();
        for (idx, img) in images.iter().enumerate() {
            if img.page_untouched {
                continue;
            }
            let key = (effective_owner[idx], img.name_in_owner.clone(), img.occurrence);
            if replaced_or_removed.contains(&key) {
                continue;
            }
            let Some(id) = img.xobject_id else { continue };
            let (c, _) = color_plan(img, s);
            if c == ImageColor::None {
                untouched_in_images.insert(id);
            } else if let Ok(st) = doc.get_object(id).and_then(|o| o.as_stream()) {
                let empty = extract::empty_bit(&doc, &st.dict, img.resolved_cs.as_ref(), false);
                if let Some(&prev) = expected_by_id.get(&id) {
                    if prev != (c, empty) {
                        conflicting_shared.insert(id);
                    }
                } else {
                    expected_by_id.insert(id, (c, empty));
                }
            }
        }
        for (id, indices) in groups {
            // (draw, change, changed, variant index)
            type GroupEntry = (usize, ImageColor, bool, Option<usize>);
            let mut results: Vec<GroupEntry> = Vec::with_capacity(indices.len());
            // the same change on the same stream gives the same variant: keyed by what it depends on
            let mut memo: HashMap<String, (bool, Option<usize>)> = HashMap::new();
            // variants are shared within this image's draws only (one source stream)
            let group_start = color_variants.len();
            {
                let st = doc.get_object(id).and_then(|o| o.as_stream()).map_err(|e| JobError::Failed("image", e.to_string()))?;
                for &i in &indices {
                    let img = &images[i];
                    let (img_color, _) = color_plan(img, s);
                    let key = format!("{img_color:?}|{:?}|{:?}|{}", img.resolved_cs, img.color_resources, img.bitmap);
                    if let Some(&(changed, v)) = memo.get(&key) {
                        results.push((i, img_color, changed, v));
                        continue;
                    }
                    let mut variant: Option<Stream> = None;
                    let mut changed = false;
                    let mut done = false;
                    if !img.bitmap && matches!(img_color, ImageColor::DeviceGray(_)) {
                        // a calibrated gray keeps its tones: its curve is applied to the samples
                        // (the scan never plans DeviceGray for a curve it cannot read)
                        let tone = st.dict.get(b"ColorSpace").map_or(GrayTone::Device, |o| crate::pdf::colorspace::gray_tone(&doc, o, img.color_resources.as_ref()));
                        match tone {
                            GrayTone::Device => {}
                            GrayTone::Curve(lut) => {
                                let (gw, gh, mut px) = extract::gray8_with_cs(&doc, st, img.resolved_cs.as_ref(), img.color_resources.as_ref())
                                    .map_err(|e| JobError::Failed("image", format!("page {} image {}: {e}", img.page, img.object_name)))?;
                                crate::pdf::colorspace::remap_gray(&mut px, &lut);
                                variant = Some(write::gray_xobject(gw, gh, &px, Some(Object::Name(b"DeviceGray".to_vec()))));
                                changed = true;
                                done = true;
                            }
                            GrayTone::Unreadable => {
                                return Err(JobError::Failed("image", format!("page {} image {}: DeviceGray planned on a gray profile whose curve cannot be read", img.page, img.object_name)));
                            }
                        }
                    }
                    if !done {
                        let empty = extract::empty_bit(&doc, &st.dict, img.resolved_cs.as_ref(), false);
                        let mut dict = st.dict.clone();
                        changed = apply_image_color(&doc, &mut dict, img_color, empty, img.color_resources.as_ref());
                        variant = changed.then(|| Stream::new(dict, st.content.clone()).with_compression(false));
                    }
                    // an identical variant from another key (e.g. two names for one colour space)
                    let v = variant.map(|new_st| {
                        color_variants[group_start..]
                            .iter()
                            .position(|x| x.as_ref().is_some_and(|x| x.dict == new_st.dict && x.content == new_st.content))
                            .map(|p| group_start + p)
                            .unwrap_or_else(|| {
                            color_variants.push(Some(new_st));
                            variant_ids.push(None);
                            color_variants.len() - 1
                        })
                    });
                    memo.insert(key, (changed, v));
                    results.push((i, img_color, changed, v));
                }
            }
            let first = results[0];
            let all_same = results.iter().all(|&(_, _, ch, v)| ch == first.2 && v == first.3);
            let can_mutate_in_place = !untouched_xobjects.contains(&id)
                && !untouched_in_images.contains(&id)
                && !conflicting_shared.contains(&id)
                && !implicit_drawers
                && !write::xobject_has_non_resource_referrers(&doc, id)
                && all_same;
            if can_mutate_in_place {
                if let (true, Some(v)) = (first.2, first.3) {
                    count_color(&mut summary, first.1);
                    if let Ok(st_mut) = doc.get_object_mut(id).and_then(|o| o.as_stream_mut()) {
                        if let Some(new_st) = color_variants[v].take() {
                            *st_mut = new_st;
                        }
                    }
                    let img = &images[first.0];
                    log.detail(&format!("p.{} {}: {:?} (in place)", img.page, img.object_name, first.1));
                }
            } else if results.iter().any(|&(_, _, ch, _)| ch) {
                for (i, img_color, changed, v) in results {
                    if let (true, Some(variant)) = (changed, v) {
                        let img = &images[i];
                        log.detail(&format!("p.{} {}: {:?} (shared colour variant {variant})", img.page, img.object_name, img_color));
                        push(effective_owner[i], OwnerEntry::Image(i, OwnerItem::SwapXObject { variant, img_color }), &mut by_owner);
                    }
                }
            }
        }
    }

    // ── conformance plan, part 1: what the rewrite is about to change ──
    let draw_key = |i: usize| (effective_owner[i], images[i].name_in_owner.clone(), images[i].occurrence);
    let mut conform_plan = ConformancePlan::default();
    let mut conform_local: HashMap<(OwnerRef, String, u32), Affine> = HashMap::new();
    let max_id_before_rewrite = doc.max_id;
    if plan_on {
        for p in &processed {
            conform_local.insert(draw_key(p.index), p.local);
        }
        // colour changed in place (K value, DeviceGray, stencil fill): same pixels, same place,
        // checked by 2B like a replaced draw (the presence check looks at resampled images only)
        if conform_on {
            for &i in &in_place {
                conform_local.entry(draw_key(i)).or_insert(Affine::IDENTITY);
            }
        }
        let inv_by_key: HashMap<&str, &scan::FormInvocation> = result.form_invocations.iter().map(|f| (f.key.as_str(), f)).collect();
        // forms from the page down to an image's owner (None when a link is missing)
        let form_path = |img: &PlacedImage| -> Option<Vec<conform::FormStep>> {
            let mut steps = Vec::new();
            let mut key = img.owner_key.as_str();
            for _ in 0..64 {
                if img.owner_id.is_none() || key.starts_with("PAGE:") && !key.contains('/') {
                    break;
                }
                let inv = inv_by_key.get(key)?;
                if inv.is_pattern {
                    return None;
                }
                steps.push(conform::FormStep {
                    name_in_parent: inv.name_in_parent.clone(),
                    occurrence: inv.occurrence_in_parent,
                    form_id: inv.form_id,
                    cloned: cloned_forms.contains(&inv.form_id),
                });
                key = inv.parent_key.as_str();
            }
            steps.reverse();
            Some(steps)
        };
        let edited: HashSet<(OwnerRef, String, u32)> =
            conform_local.keys().cloned().chain(to_remove.iter().chain(in_place.iter()).map(|&i| draw_key(i))).collect();
        let removed: HashSet<(OwnerRef, String, u32)> = to_remove.iter().map(|&i| draw_key(i)).collect();
        let mut pages: Vec<u32> = Vec::new();
        for (i, img) in images.iter().enumerate() {
            if img.page_untouched || untouched_page_ids.contains(&img.page_id) {
                continue;
            }
            let key = draw_key(i);
            if !edited.contains(&key) {
                continue;
            }
            pages.push(img.page);
            if let Some(id) = img.xobject_id {
                conform_plan.touched_orig_xobjects.insert(id);
            }
            // every draw of a replaced image, also those from a shared form (same `local`)
            if let Some(local) = conform_local.get(&key) {
                let ctm = Affine::from_array(img.matrix);
                let rx = if img.page_res_x > 0.0 { img.res_x / img.page_res_x } else { 1.0 };
                let ry = if img.page_res_y > 0.0 { img.res_y / img.page_res_y } else { 1.0 };
                conform_plan.replaced_orig_xobjects.push(img.xobject_id);
                conform_plan.replaced_images.push(ReplacedImageCheck {
                    page: img.page,
                    orig_ctm: img.matrix,
                    target_ctm: ctm.concat(*local).to_array(),
                    rotation: img.rotation,
                    page_res_x: img.page_res_x,
                    page_res_y: img.page_res_y,
                    resize_factor: rx.max(ry),
                    tiled: img.in_pattern,
                });
            }
            // intentional removals, applied to the expected original; inside a form split into
            // variants, only for this invocation (its path of forms is copied there)
            if removed.contains(&key) {
                match form_path(img) {
                    Some(path) => conform_plan.removed_draws.push(RemovedDraw {
                        page: img.page,
                        page_id: img.page_id,
                        owner_id: img.owner_id,
                        name_in_owner: img.name_in_owner.clone(),
                        occurrence: img.occurrence,
                        path,
                    }),
                    None if img.owner_id.is_none_or(|f| !cloned_forms.contains(&f)) => conform_plan.removed_draws.push(RemovedDraw {
                        page: img.page,
                        page_id: img.page_id,
                        owner_id: img.owner_id,
                        name_in_owner: img.name_in_owner.clone(),
                        occurrence: img.occurrence,
                        path: Vec::new(),
                    }),
                    None => log.line(&format!("p.{} {}: removal inside a shared form not verifiable (form path unknown)", img.page, img.object_name)),
                }
            }
        }
        let page_num_of: HashMap<lopdf::ObjectId, u32> = doc.get_pages().into_iter().map(|(n, id)| (id, n)).collect();
        for (owner, ..) in &form_swaps {
            if let OwnerRef::Page(pid) = owner {
                if !untouched_page_ids.contains(pid) {
                    pages.extend(page_num_of.get(pid));
                }
            }
        }
        pages.sort_unstable();
        pages.dedup();
        conform_plan.modified_pages = pages;
    }

    // ── 3b. rewrite each owner stream ──
    for mut p in processed {
        let i = p.index;
        match fault_target {
            Some((t, Fault::DropDraw)) if t == i => {
                push(effective_owner[i], OwnerEntry::Image(i, OwnerItem::Remove), &mut by_owner);
                continue;
            }
            Some((t, Fault::ShiftDraw(dx, dy))) if t == i => {
                let ctm = Affine::from_array(images[i].matrix);
                let target = Affine::new(1.0, 0.0, 0.0, 1.0, dx, dy).concat(ctm.concat(p.local));
                if let Some(inv) = ctm.inverse() {
                    p.local = inv.concat(target);
                }
            }
            _ => {}
        }
        if let Some(m) = p.mask.take() {
            let id = doc.add_object(m);
            p.main.dict.set("Mask", Object::Reference(id));
        }
        // which original image this new one replaces, found again after renumbering (presence
        // check of overlapping draws); removed before saving
        if plan_on {
            if let Some(oid) = images[i].xobject_id {
                p.main.dict.set(ORIG_MARK, vec![Object::Integer(i64::from(oid.0)), Object::Integer(i64::from(oid.1))]);
            }
        }
        push(effective_owner[i], OwnerEntry::Image(i, OwnerItem::Replace(Box::new(p))), &mut by_owner);
    }
    for &i in &to_remove {
        push(effective_owner[i], OwnerEntry::Image(i, OwnerItem::Remove), &mut by_owner);
    }
    for (owner, name, occurrence, target, is_pattern) in form_swaps {
        if is_pattern {
            push(owner, OwnerEntry::SwapPattern { name, target }, &mut by_owner);
        } else {
            push(owner, OwnerEntry::SwapForm { name, occurrence, target }, &mut by_owner);
        }
    }
    // Rewrite deepest Forms/Patterns first, then enclosing Forms/Patterns, then Pages.
    order.sort_by(|a, b| match (a, b) {
        (OwnerRef::Form(fa), OwnerRef::Form(fb)) => form_depth.get(fb).copied().unwrap_or(0).cmp(&form_depth.get(fa).copied().unwrap_or(0)),
        (OwnerRef::Form(_), OwnerRef::Page(_)) => std::cmp::Ordering::Less,
        (OwnerRef::Page(_), OwnerRef::Form(_)) => std::cmp::Ordering::Greater,
        (OwnerRef::Page(_), OwnerRef::Page(_)) => std::cmp::Ordering::Equal,
    });
    let owners_total = order.len();
    // images replaced or removed: shared resources may stop naming them before pruning
    let mut touched: HashSet<lopdf::ObjectId> = HashSet::new();
    // forms / Type 3 glyphs shared by many pages are read once
    let mut draw_cache = write::DrawCache::default();
    for (k, owner) in order.iter().enumerate() {
        check()?;
        let items = by_owner.remove(owner).unwrap_or_default();
        let fallback = match owner {
            OwnerRef::Form(fid) => form_fallbacks.get(fid).and_then(|f| f.clone()).or_else(|| {
                items.iter().find_map(|entry| match entry {
                    OwnerEntry::Image(idx, _) => doc
                        .get_page_resources(images[*idx].page_id)
                        .ok()
                        .and_then(|(d, ids)| d.cloned().or_else(|| ids.first().and_then(|id| doc.get_dictionary(*id).ok()).cloned())),
                    OwnerEntry::SwapForm { .. } | OwnerEntry::SwapPattern { .. } => None,
                })
            }),
            OwnerRef::Page(_) => None,
        };
        let existing_bytes = write::owner_content(&doc, *owner).ok();
        let mut taken: HashSet<String> = existing_bytes.as_deref().map(write::drawn_names).unwrap_or_default();
        let mut taken_patterns: HashSet<String> = existing_bytes.as_deref().map(write::pattern_names).unwrap_or_default();
        let xobjects_now = lopdf::Dictionary::new();
        let mut form_names: HashMap<lopdf::ObjectId, String> = HashMap::new();
        let mut pattern_names_map: HashMap<lopdf::ObjectId, String> = HashMap::new();
        let initial_fill = match owner {
            OwnerRef::Form(fid) => form_entry_fill.get(fid).cloned().unwrap_or_default(),
            OwnerRef::Page(_) => Fill::default(),
        };
        let mut changes = OwnerChanges {
            owner: *owner,
            new_xobjects: vec![],
            new_xobject_refs: vec![],
            new_pattern_refs: vec![],
            edits: vec![],
            fallback_resources: fallback,
            initial_fill,
        };
        for entry in items {
            match entry {
                OwnerEntry::SwapForm { name, occurrence, target } => {
                    let new_name = form_names
                        .entry(target)
                        .or_insert_with(|| {
                            let n = write::free_name(&xobjects_now, &name, &mut taken);
                            changes.new_xobject_refs.push((n.clone(), target));
                            n
                        })
                        .clone();
                    changes.edits.push(Edit { name, occurrence, kind: EditKind::SwapName { new_name } });
                }
                OwnerEntry::SwapPattern { name, target } => {
                    let new_name = pattern_names_map
                        .entry(target)
                        .or_insert_with(|| {
                            let n = write::free_name(&xobjects_now, &name, &mut taken_patterns);
                            changes.new_pattern_refs.push((n.clone(), target));
                            n
                        })
                        .clone();
                    changes.edits.push(Edit { name, occurrence: 0, kind: EditKind::SwapPattern { new_name } });
                }
                OwnerEntry::Image(i, item) => {
                    let img = &images[i];
                    let (name, occurrence) = (img.name_in_owner.clone(), img.occurrence);
                    match item {
                        OwnerItem::Remove => {
                            changes.edits.push(Edit { name, occurrence, kind: EditKind::Remove });
                            summary.removed += 1;
                            log.detail(&format!("p.{} {}: removed (outside the trim box)", img.page, img.object_name));
                        }
                        OwnerItem::Fill(f) => changes.edits.push(Edit { name, occurrence, kind: EditKind::Fill(f) }),
                        OwnerItem::SwapXObject { variant, img_color } => {
                            let new_name = write::free_name(&xobjects_now, &img.name_in_owner, &mut taken);
                            count_color(&mut summary, img_color);
                            let vid = match variant_ids[variant] {
                                Some(vid) => vid,
                                None => {
                                    let st = color_variants[variant].take().ok_or_else(|| JobError::Failed("image", "colour variant used twice".into()))?;
                                    let vid = doc.add_object(Object::Stream(st));
                                    variant_ids[variant] = Some(vid);
                                    vid
                                }
                            };
                            changes.new_xobject_refs.push((new_name.clone(), vid));
                            changes.edits.push(Edit { name, occurrence, kind: EditKind::SwapName { new_name } });
                        }
                        OwnerItem::Replace(p) => {
                            let p = *p;
                            let new_name = write::free_name(&xobjects_now, &img.name_in_owner, &mut taken);
                            let under = p.under.map(|st| {
                                let n = write::free_name(&xobjects_now, &format!("{}_gray", img.name_in_owner), &mut taken);
                                changes.new_xobjects.push((n.clone(), st));
                                n
                            });
                            count_color(&mut summary, p.img_color);
                            if p.mask_recolored {
                                summary.recolored += 1;
                            }
                            changes.new_xobjects.push((new_name.clone(), p.main));
                            changes.edits.push(Edit {
                                name,
                                occurrence,
                                kind: EditKind::Replace {
                                    new_name,
                                    local: p.local,
                                    under,
                                    mask_fill: p.mask_fill,
                                    fill: p.fill,
                                    // the pixels were turned (resize.rs: |rotation| > 0.001°)
                                    clip_to_source: p.resized && img.rotation.abs() > 0.001,
                                },
                            });
                        }
                    }
                }
            }
        }
        let (owner_touched, stats) =
            write::apply_owner_stats(&mut doc, changes, &mut draw_cache).map_err(|e| JobError::Failed("rewrite", format!("{owner:?}: {e}")))?;
        touched.extend(owner_touched);
        summary.recolored += stats.fill_recolored;
        summary.device_gray += stats.fill_device_gray;
        progress(Progress {
            phase: "rewrite",
            done: k + 1,
            total: owners_total,
            percent: rewrite_from + rewrite_span * (k + 1) as f64 / owners_total.max(1) as f64,
        });
    }
    check()?;
    // replaced / removed images and old content streams are no longer referenced; always
    // pruned, also with nothing rewritten (stale object-stream / xref-stream containers)
    let pruned = write::prune_unused(&mut doc, &touched, &untouched_page_ids, &untouched_forms);
    log.detail(&format!("{pruned} unused objects dropped"));
    for snap in &untouched_snapshots {
        let page_dict = doc.get_dictionary(snap.page_id).map_err(|e| JobError::Failed("rewrite", e.to_string()))?;
        if page_dict.get(b"Contents").ok() != snap.contents_entry.as_ref()
            || page_dict.get(b"Resources").ok() != snap.resources_entry.as_ref()
        {
            return Err(JobError::Failed("rewrite", format!("untouched page {} was modified", snap.page_num)));
        }
    }
    // conformance plan, part 2: images of the output that are new (replaced, clones of shared
    // images recoloured, grayscale residues; not forms) or recoloured in place. They are tagged
    // so their ids can be found again after renumbering, and untagged before saving.
    const CONFORM_MARK: &[u8] = b"JBJConformMark";
    if plan_on {
        let is_image = |o: &Object| {
            o.as_stream().ok().and_then(|st| st.dict.get(b"Subtype").ok()).and_then(|t| t.as_name().ok()) == Some(&b"Image"[..])
        };
        let mut out_ids: Vec<lopdf::ObjectId> =
            doc.objects.iter().filter(|(id, o)| id.0 > max_id_before_rewrite && is_image(o)).map(|(id, _)| *id).collect();
        out_ids.extend(conform_plan.touched_orig_xobjects.iter().filter(|id| doc.objects.get(id).is_some_and(is_image)));
        for id in out_ids {
            if let Some(st) = doc.objects.get_mut(&id).and_then(|o| o.as_stream_mut().ok()) {
                st.dict.set(CONFORM_MARK, true);
            }
        }
    }
    if pruned > 0 && !doc.is_encrypted() {
        // close the gaps the dropped objects leave (no free xref entries / split /Index)
        doc.renumber_objects();
    }
    if plan_on {
        for (id, o) in doc.objects.iter_mut() {
            if let Ok(st) = o.as_stream_mut() {
                if st.dict.remove(CONFORM_MARK).is_some() {
                    conform_plan.touched_out_xobjects.insert(*id);
                }
                if let Some(Object::Array(a)) = st.dict.remove(ORIG_MARK) {
                    if let [Object::Integer(n), Object::Integer(g)] = a.as_slice() {
                        conform_plan.out_xobjects_of.entry((*n as u32, *g as u16)).or_default().insert(*id);
                    }
                }
            }
        }
    }
    if let Some((i, Fault::CoverDraw)) = fault_target {
        cover_draw(&mut doc, &images[i]).map_err(|e| JobError::Failed("rewrite", format!("test fault: {e}")))?;
    }
    verify_document_before_save(&doc, result.pages, &untouched_snapshots)?;

    // ── 3c. conformance check (optional): reload original only now, render and compare ──
    if conform_on && !conform_plan.modified_pages.is_empty() {
        check()?;
        let t = Instant::now();
        let total_pages = conform_plan.modified_pages.len();
        log.line(&format!(
            "conformance check: {} page(s), {} replaced draw(s), {} removed draw(s)",
            total_pages,
            conform_plan.replaced_images.len(),
            conform_plan.removed_draws.len()
        ));
        progress(Progress { phase: "verify", done: 0, total: total_pages, percent: 83.0 });
        // the original as loaded: from the index kept at the start (its streams read back per
        // block), or loaded again when the index was refused
        let orig = match orig_index.take() {
            Some(i) => conform::Original::Indexed(i),
            None => conform::Original::Loaded(scan::load(&job.input).map_err(|e| match e {
                scan::ScanError::Cancelled => JobError::Cancelled,
                other => JobError::Failed("conformanceInternal", format!("reload original: {other}")),
            })?),
        };
        check()?;
        let verify_progress = |done: usize, total: usize| {
            progress(Progress { phase: "verify", done, total, percent: 83.0 + 13.0 * done as f64 / total.max(1) as f64 });
        };
        let verified = conform::verify_modified_pages_report(orig, &doc, &conform_plan, s, debug_dir.is_some(), cancel, &verify_progress);
        match verified {
            Ok((n, metrics)) => {
                summary.verified_pages = n;
                for m in &metrics {
                    log.detail(&format!("conformance 2B {m}"));
                }
                if let Some(worst) = metrics.iter().filter(|m| m.ncc.is_some()).min_by(|a, b| a.ncc.partial_cmp(&b.ncc).unwrap_or(std::cmp::Ordering::Equal)) {
                    log.line(&format!("conformance 2B lowest correlation: {worst}"));
                }
                if let Some(worst) = metrics.iter().max_by(|a, b| a.worst_zone.total_cmp(&b.worst_zone)) {
                    log.line(&format!("conformance 2B worst zone: {worst}"));
                }
                if let Some(worst) = metrics.iter().max_by(|a, b| a.patch_mm2.total_cmp(&b.patch_mm2)) {
                    log.line(&format!("conformance 2B largest patch: {worst}"));
                }
                log.line(&format!("conformance check passed: {n} page(s) verified in {:.1}s", t.elapsed().as_secs_f64()));
            }
            Err(ConformanceError::Cancelled) => return Err(JobError::Cancelled),
            Err(ConformanceError::Internal(e)) => {
                log.line(&format!("conformance check could not run: {e}"));
                return Err(JobError::Failed("conformanceInternal", e));
            }
            Err(ConformanceError::Failed(f)) => {
                if let (Some(dir), Some((orig, out, diff))) = (debug_dir.as_deref(), f.debug_images.as_ref()) {
                    for (suffix, img) in [("orig", orig), ("out", out), ("diff", diff)] {
                        if img.width > 0 && img.height > 0 {
                            let path = dir.join(format!("Page_{}_conformita_{suffix}.tif", f.page));
                            write_debug_bytes(&path, &tiff::write_gray(img.width, img.height, &img.pixels), log);
                        }
                    }
                }
                let code = match f.kind {
                    ConformanceFailureKind::Overlay => "conformanceOverlay",
                    ConformanceFailureKind::Image => "conformanceImage",
                    ConformanceFailureKind::Removal => "conformanceRemoval",
                    ConformanceFailureKind::Presence => "presence",
                };
                log.line(&format!("conformance check FAILED on page {} ({code}): {} — no PDF written", f.page, f.detail));
                return Err(JobError::Failed(code, format!("{}: {}", f.page, f.detail)));
            }
        }
    }

    // ── 3d. presence check (when the conformance check is off): every resampled image is in
    //    the output, in its place, readable and visible (72 dpi renders, see conform.rs) ──
    if !conform_on && !conform_plan.replaced_images.is_empty() {
        check()?;
        let t = Instant::now();
        let mut pages: Vec<u32> = conform_plan.replaced_images.iter().map(|c| c.page).collect();
        pages.sort_unstable();
        pages.dedup();
        let total_pages = pages.len();
        let presence_from = rewrite_from + rewrite_span;
        progress(Progress { phase: "save", done: 0, total: total_pages, percent: presence_from });
        let orig = match orig_index.take() {
            Some(i) => conform::Original::Indexed(i),
            None => conform::Original::Loaded(scan::load(&job.input).map_err(|e| match e {
                scan::ScanError::Cancelled => JobError::Cancelled,
                other => JobError::Failed("presenceInternal", format!("reload original: {other}")),
            })?),
        };
        check()?;
        let presence_progress = |done: usize, total: usize| {
            progress(Progress { phase: "save", done, total, percent: presence_from + (save_from - presence_from) * done as f64 / total.max(1) as f64 });
        };
        match conform::verify_presence_report(orig, &doc, &conform_plan, s, debug_dir.is_some(), cancel, &presence_progress) {
            Ok((n, metrics)) => {
                for m in &metrics {
                    log.detail(&format!("presence {m}"));
                }
                if let Some(worst) = metrics.iter().filter(|m| m.ncc.is_some()).min_by(|a, b| a.ncc.partial_cmp(&b.ncc).unwrap_or(std::cmp::Ordering::Equal)) {
                    log.line(&format!("presence lowest correlation: {worst}"));
                }
                let mut unverified: Vec<u32> = metrics.iter().filter(|m| m.unverified).map(|m| m.page).collect();
                unverified.dedup();
                if !unverified.is_empty() {
                    log.line(&format!("presence check: draws not verifiable on pages {unverified:?} (the original shows nothing in the render, the output does)"));
                }
                log.line(&format!("presence check passed: {n} page(s), {} draw(s) in {:.1}s", conform_plan.replaced_images.len(), t.elapsed().as_secs_f64()));
                summary.presence_pages = n;
                summary.presence_unverified_pages = unverified;
            }
            Err(ConformanceError::Cancelled) => return Err(JobError::Cancelled),
            Err(ConformanceError::Internal(e)) => {
                log.line(&format!("presence check could not run: {e}"));
                return Err(JobError::Failed("presenceInternal", e));
            }
            Err(ConformanceError::Failed(f)) => {
                if let (Some(dir), Some((orig, out, diff))) = (debug_dir.as_deref(), f.debug_images.as_ref()) {
                    for (suffix, img) in [("orig", orig), ("out", out), ("diff", diff)] {
                        if img.width > 0 && img.height > 0 {
                            let path = dir.join(format!("Page_{}_presenza_{suffix}.tif", f.page));
                            write_debug_bytes(&path, &tiff::write_gray(img.width, img.height, &img.pixels), log);
                        }
                    }
                }
                log.line(&format!("presence check FAILED on page {}: {} — no PDF written", f.page, f.detail));
                return Err(JobError::Failed("presence", format!("{}: {}", f.page, f.detail)));
            }
        }
    }
    drop(orig_index);

    // ── 4. save (temporary file, then rename: a failed save never leaves half a PDF) ──
    progress(Progress { phase: "save", done: 0, total: 1, percent: save_from });
    let tmp = temp_path(&job.output);
    // removed on every way out of here (error, cancel, panic) unless renamed to the output
    let mut tmp_guard = TempGuard(Some(tmp.clone()));
    // object streams in the source: compressed xref entries (also those a classic table
    // brings in through /XRefStm in hybrid files). An xref stream with only plain entries
    // has none, so the output stays classic too.
    let modern = !doc.is_encrypted() && doc.reference_table.entries.values().any(|e| matches!(e, lopdf::xref::XrefEntry::Compressed { .. }));
    if modern && doc.version.as_str() < "1.5" {
        // object and xref streams are PDF 1.5
        doc.version = "1.5".to_string();
    }
    // the file about to be written: every stream plus the object syntax around it
    let estimate = doc.objects.values().map(|o| o.as_stream().map(|st| st.content.len() as u64 + 200).unwrap_or(100)).sum::<u64>();
    check_space(out_dir, estimate + estimate / 50 + (1 << 20))?;
    let save = (|| -> std::io::Result<()> {
        let tmp_file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(true).open(&tmp)?;
        let mut f = std::io::BufWriter::new(tmp_file);
        // a source with object streams keeps them (a plain save would write every small
        // object uncompressed); classic files stay classic
        if modern {
            doc.save_modern(&mut f).map_err(std::io::Error::other)?;
        } else {
            doc.save_to(&mut f).map_err(std::io::Error::other)?;
        }
        std::io::Write::flush(&mut f)?;
        // on disk before the rename: a crash or power cut never leaves a renamed, empty PDF
        let file = f.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        let len = file.metadata()?.len();
        if len < 16 {
            return Err(std::io::Error::other("saved PDF is empty"));
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut r = &file;
        let tail_start = len.saturating_sub(64);
        r.seek(SeekFrom::Start(tail_start))?;
        let mut tail = Vec::new();
        r.read_to_end(&mut tail)?;
        if !tail.windows(5).any(|w| w == b"%%EOF") {
            return Err(std::io::Error::other("saved PDF missing %%EOF trailer"));
        }
        drop(file);
        if cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("cancelled"));
        }
        Ok(())
    })();
    if let Err(e) = save {
        let _ = std::fs::remove_file(&tmp);
        if cancel.load(Ordering::Relaxed) {
            return Err(JobError::Cancelled);
        }
        return Err(JobError::Failed("write", format!("{}: {e}", job.output.display())));
    }
    // the processed document is on disk: free it before reading the file back
    drop(doc);

    // ── 5. structural audit of the file just written (always on): read back from disk and
    //       compared draw by draw with the original, independently of the rewrite plan ──
    let t_audit = Instant::now();
    let rules = audit::AuditRules::from_settings(s);
    let audited = audit::audit_saved_file(&tmp, &result.draws, &result.unreadable_pages, result.pages, &rules, cancel);
    match audited {
        Ok(st) => log.line(&format!(
            "structural audit passed in {:.1}s: {} draws in the original, {} in the saved PDF ({} resampled, {} removed, {} grayscale split)",
            t_audit.elapsed().as_secs_f64(),
            st.draws_original,
            st.draws_saved,
            st.resampled,
            st.removed,
            st.split
        )),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(match e {
                audit::AuditError::Cancelled => JobError::Cancelled,
                audit::AuditError::Unreadable(detail) => {
                    log.line(&format!("structural audit: the saved PDF cannot be read back: {detail} — no PDF written"));
                    JobError::Failed("structure", format!("0: saved file unreadable: {detail}"))
                }
                audit::AuditError::Failed(f) => {
                    log.line(&format!("structural audit FAILED on page {}: {} — no PDF written", f.page, f.detail));
                    JobError::Failed("structure", format!("{}: {}", f.page, f.detail))
                }
            });
        }
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&tmp);
        return Err(JobError::Cancelled);
    }
    if let Err(e) = std::fs::rename(&tmp, &job.output) {
        let _ = std::fs::remove_file(&tmp);
        return Err(JobError::Failed("write", format!("{}: {e}", job.output.display())));
    }
    tmp_guard.0 = None;
    progress(Progress { phase: "save", done: 1, total: 1, percent: 100.0 });

    summary.output = job.output.display().to_string();
    summary.output_size = std::fs::metadata(&job.output).map(|m| m.len()).unwrap_or(0);
    summary.debug_dir = debug_dir.map(|d| d.display().to_string());
    summary.seconds = t0.elapsed().as_secs_f64();
    log.line(&format!(
        "JOB done in {:.1}s: {} resampled, {} removed, {} lightened, {} recolored, {} DeviceGray, {} unsupported left, {} shared → {} ({} bytes)",
        summary.seconds, summary.resampled, summary.removed, summary.lightened, summary.recolored, summary.device_gray, summary.left_unsupported, summary.shared, summary.output, summary.output_size
    ));
    Ok(summary)
}

/// True when the last bytes of the file, trailing whitespace aside, are `%%EOF`.
fn ends_with_eof(path: &Path) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(1024)))?;
    let mut tail = Vec::new();
    f.read_to_end(&mut tail)?;
    let end = tail.iter().rposition(|b| !matches!(b, b' ' | b'\r' | b'\n' | b'\t' | b'\x0c' | 0)).map_or(0, |i| i + 1);
    Ok(tail[..end].ends_with(b"%%EOF"))
}

/// Copies `input` to `output` byte for byte through the temporary file: written, forced to
/// disk, checked (same length, ends with `%%EOF`), then renamed.
fn copy_unchanged(input: &Path, output: &Path, cancel: &AtomicBool) -> Result<(), JobError> {
    let tmp = temp_path(output);
    let mut guard = TempGuard(Some(tmp.clone()));
    let copied = (|| -> std::io::Result<()> {
        let mut from = std::fs::File::open(input)?;
        let src_len = from.metadata()?.len();
        let mut to = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?;
        std::io::copy(&mut from, &mut to)?;
        to.sync_all()?;
        if to.metadata()?.len() != src_len {
            return Err(std::io::Error::other("copy is incomplete"));
        }
        drop(to);
        if !ends_with_eof(&tmp)? {
            return Err(std::io::Error::other("copied PDF missing %%EOF trailer"));
        }
        Ok(())
    })();
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&tmp);
        return Err(JobError::Failed("write", format!("{}: {e}", output.display())));
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(&tmp);
        return Err(JobError::Cancelled);
    }
    if let Err(e) = std::fs::rename(&tmp, output) {
        let _ = std::fs::remove_file(&tmp);
        return Err(JobError::Failed("write", format!("{}: {e}", output.display())));
    }
    guard.0 = None;
    Ok(())
}

/// Fails with "noSpace" when the output volume has fewer than `needed` bytes free
/// (nothing is checked when the free space cannot be read).
fn check_space(dir: &Path, needed: u64) -> Result<(), JobError> {
    match crate::disk::available_space(dir) {
        Some(free) if free < needed => Err(JobError::Failed("noSpace", format!("{needed} {free}"))),
        _ => Ok(()),
    }
}

fn apply_color_ok(c: ImageColor) -> bool {
    c != ImageColor::None
}

fn count_color(summary: &mut Summary, c: ImageColor) {
    match c {
        ImageColor::DeviceGray(_) => summary.device_gray += 1,
        ImageColor::RecolorIndexed(_) => summary.recolored += 1,
        ImageColor::None => {}
    }
}

/// Applies a non-stencil colour change to an image dictionary; true if something changed.
fn apply_image_color(
    doc: &lopdf::Document,
    dict: &mut lopdf::Dictionary,
    c: ImageColor,
    empty_bit: u8,
    resources: Option<&lopdf::Dictionary>,
) -> bool {
    match c {
        ImageColor::None => false,
        ImageColor::DeviceGray(level) => {
            color::to_device_gray(dict, empty_bit, level);
            true
        }
        ImageColor::RecolorIndexed(level) => color::recolor_indexed_black_with_resources(doc, dict, resources, level),
    }
}

fn inline_inherited_colorspace(doc: &lopdf::Document, dict: &mut lopdf::Dictionary, resources: Option<&lopdf::Dictionary>) {
    let Ok(mut cs_obj) = dict.get(b"ColorSpace").cloned() else { return };
    let mut changed = false;
    if let Some(resolved) = crate::pdf::colorspace::lookup_named(doc, &cs_obj, resources) {
        if resolved != &cs_obj {
            cs_obj = resolved.clone();
            changed = true;
        }
    }
    if let Ok(mut arr) = doc.dereference(&cs_obj).map(|(_, o)| o).unwrap_or(&cs_obj).as_array().cloned() {
        if arr.first().and_then(|o| o.as_name().ok()).is_some_and(|n| matches!(n, b"Indexed" | b"I")) {
            if let Some(base) = arr.get(1) {
                if let Some(resolved_base) = crate::pdf::colorspace::lookup_named(doc, base, resources) {
                    if resolved_base != base {
                        arr[1] = resolved_base.clone();
                        cs_obj = Object::Array(arr);
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        dict.set("ColorSpace", cs_obj);
    }
}

fn sanitize_debug_component(raw: &str, fallback: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    while out.starts_with(['_', '.']) {
        out.remove(0);
    }
    while out.ends_with(['_', '.']) {
        out.pop();
    }
    if out.len() > 80 {
        let mut end = 80;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    if out.is_empty() {
        out = fallback.to_string();
    }
    let upper = out.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if reserved { format!("_{out}") } else { out }
}

fn clean_stale_debug_tiffs(dir: &Path, log: &Log) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff")) {
            if let Err(e) = std::fs::remove_file(&path) {
                log.line(&format!("debug cleanup failed ({}): {e}", path.display()));
            }
        }
    }
}

fn write_debug_tiff(bm: &tiff::Bitmap, path: &Path, log: &Log) {
    if let Err(e) = tiff::write_file(bm, path) {
        log.line(&format!("debug write failed ({}): {e}", path.display()));
    }
}

fn write_debug_bytes(path: &Path, bytes: &[u8], log: &Log) {
    if let Err(e) = std::fs::write(path, bytes) {
        log.line(&format!("debug write failed ({}): {e}", path.display()));
    }
}

/// Peak bytes one image may need while it is processed: source samples, engine buffers and the
/// encoded result, from the sizes measured by the scan (nothing decoded yet). An estimate on the
/// safe side of the buffers in `imaging/resize.rs`, `imaging/copydot.rs`, `imaging/bluenoise.rs`.
fn work_bytes(img: &PlacedImage, w: &Work, s: &Settings) -> u64 {
    let (sw, sh) = (u64::from(img.pixel_width), u64::from(img.pixel_height));
    let (dw, dh) = if w.resize { (u64::from(img.resize_w), u64::from(img.resize_h)) } else { (sw, sh) };
    let src_px = sw.saturating_mul(sh);
    let dst_px = dw.saturating_mul(dh);
    let packed = |x: u64, y: u64| x.div_ceil(8).saturating_mul(y);
    let rotated = w.resize && img.rotation.abs() > 0.001;
    // a turned image becomes its upright bounding box: up to twice the pixels
    let turn = |px: u64| -> u64 {
        if !rotated {
            return px;
        }
        let r = img.rotation.to_radians();
        let k = r.cos().abs() + r.sin().abs();
        (px as f64 * k * k).ceil().min(u64::MAX as f64) as u64
    };
    // source: packed bits; grayscale line art: 8-bit samples, black map, residue, mask bits
    let mut bytes = if img.bitmap { packed(sw, sh) } else { src_px.saturating_mul(3).saturating_add(packed(sw, sh)) };
    if w.resize {
        let copydot = s.algorithm == "copydot" && dw > 0 && dh > 0 && crate::imaging::copydot::supports(sw as f64 / dw as f64, sh as f64 / dh as f64);
        let engine = if copydot && !rotated {
            // ink copy and result, packed
            packed(dw, dh).saturating_mul(2).saturating_add(packed(sw, sh))
        } else if copydot {
            // 16-bit copy at the source size, turned canvas, dithering, then Copydot
            src_px.saturating_mul(2).saturating_add(turn(src_px).saturating_mul(5)).saturating_add(packed(dw, dh).saturating_mul(2))
        } else {
            // 16-bit engine: horizontal pass (dw × sh), result, post-processing, turned canvas, dithering
            dw.saturating_mul(sh).saturating_mul(2).saturating_add(turn(dst_px).saturating_mul(8))
        };
        bytes = bytes.saturating_add(engine);
    }
    let out_px = turn(dst_px);
    if w.holes {
        // solid map, result map, flood-fill stack
        bytes = bytes.saturating_add(out_px.saturating_mul(4));
    }
    // result bits, G4 and Flate encodings, G4 round-trip check
    bytes.saturating_add(packed(dw, dh).saturating_mul(4))
}

#[allow(clippy::too_many_arguments)]
fn process_image(
    doc: &lopdf::Document,
    img: &PlacedImage,
    s: &Settings,
    w: Work,
    mask: Option<&BlueNoiseMask>,
    debug_dir: Option<&Path>,
    cancel: &AtomicBool,
    log: &Log,
) -> Result<Processed, ProcessImageError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ProcessImageError::Cancelled);
    }
    let id = img.xobject_id.ok_or_else(|| ProcessImageError::Failed("image is not an indirect object".into()))?;
    let stream = doc.get_object(id).and_then(|o| o.as_stream()).map_err(|e| ProcessImageError::Failed(e.to_string()))?;
    let p = params_for(s, img, debug_dir.is_some());
    let safe_name = sanitize_debug_component(&img.object_name, "img");
    let tag = format!("Page_{}_{}", img.page, safe_name);
    let t = Instant::now();
    let holes = |bm: &mut tiff::Bitmap| -> Result<bool, ProcessImageError> {
        match (w.holes, mask) {
            (true, Some(m)) => {
                let st = m.apply_cancellable(bm, cancel).ok_or(ProcessImageError::Cancelled)?;
                log.detail(&format!("p.{} {}: solid blacks lightened, {} holes in {} px", img.page, img.object_name, st.holes, st.interior));
                Ok(true)
            }
            _ => Ok(false),
        }
    };

    if img.bitmap {
        let cs_fallback;
        let cs = match &img.resolved_cs {
            Some(c) => Some(c),
            None => {
                cs_fallback = stream.dict.get(b"ColorSpace").ok().and_then(|o| crate::pdf::colorspace::read(doc, o, img.color_resources.as_ref(), 0));
                cs_fallback.as_ref()
            }
        };
        // a cancel during a JBIG2 decode comes back as an error: the flag decides first
        let read = extract::bitmap_with(doc, stream, cs, img.is_stencil, Some(cancel));
        if cancel.load(Ordering::Relaxed) {
            return Err(ProcessImageError::Cancelled);
        }
        let mut bm = read.map_err(ext_err)?;
        if let Some(dir) = debug_dir {
            write_debug_tiff(&bm, &dir.join(format!("{tag}_input.tiff")), log);
        }
        let (mut out_bm, risk, copydot_fallback) = if w.resize {
            let out = resize::resize_cancellable(&bm, img.resize_w, img.resize_h, &p, cancel).ok_or(ProcessImageError::Cancelled)?;
            (out.bitmap, Some(out.risk), out.copydot_fallback)
        } else {
            (std::mem::replace(&mut bm, tiff::Bitmap::blank(1, 1, 1)), None, false)
        };
        if copydot_fallback {
            log.line(&format!(
                "p.{} {}: area coverage ratio out of range ({:.1}×{:.1} → {:.1}×{:.1} dpi), resampled with Mitchell",
                img.page, img.object_name, img.res_x, img.res_y, img.page_res_x, img.page_res_y
            ));
        }
        let lightened = holes(&mut out_bm)?;
        if let Some(f) = w.fault {
            f.on_pixels(&mut out_bm);
        }
        if let Some(dir) = debug_dir {
            write_debug_tiff(&out_bm, &dir.join(format!("{tag}.tiff")), log);
            if let Some(r) = &risk {
                write_risk(dir, &tag, r, log);
            }
        }
        let (mut main, g4_rejected) = write::bitmap_xobject_checked(&stream.dict, &out_bm, Some(cancel));
        if g4_rejected {
            log.line(&format!("p.{} {}: CCITT G4 round trip failed, stored with Flate", img.page, img.object_name));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(ProcessImageError::Cancelled);
        }
        // the old /Mask has the old size: a mask that follows the ink is rebuilt from the new
        // pixels (holes included, so they stay transparent); no other mask reaches this point
        main.dict.remove(b"Mask");
        let mask = if img.mask_follows_ink {
            let old = stream.dict.get(b"Mask").ok().and_then(|o| doc.dereference(o).ok()).and_then(|(_, o)| o.as_stream().ok());
            let Some(old) = old else {
                return Err(ProcessImageError::Failed("its /Mask is gone".into()));
            };
            let pixels = extract::mask_for_pixels(&old.dict, doc, &out_bm);
            let (m, rejected) = write::bitmap_xobject_checked(&old.dict, &pixels, Some(cancel));
            if rejected {
                log.line(&format!("p.{} {}: CCITT G4 round trip failed on its mask, stored with Flate", img.page, img.object_name));
            }
            Some(m)
        } else {
            None
        };
        // the new samples keep the original meaning, so the original polarity still applies
        let (img_color, fill) = color_plan(img, s);
        let applied = apply_image_color(doc, &mut main.dict, img_color, out_bm.photometric, img.color_resources.as_ref());
        if !applied && matches!(img_color, ImageColor::RecolorIndexed(_)) {
            log.line(&format!(
                "p.{} {}: K value not applied to its palette (no entry is pure black, or a Black separation whose alternate does not print tints as tints, e.g. a threshold)",
                img.page, img.object_name
            ));
        }
        let img_color = if applied { img_color } else { ImageColor::None };
        if img_color == ImageColor::None && img.owner_id.is_some() {
            inline_inherited_colorspace(doc, &mut main.dict, img.color_resources.as_ref());
        }
        let local = if w.resize { placement(img, out_bm.width, out_bm.height) } else { Affine::IDENTITY };
        log.detail(&format!(
            "p.{} {}: {}×{} @ {:.1} dpi → {}×{} (rot {:.2}°){}{} in {:.2}s",
            img.page,
            img.object_name,
            img.pixel_width,
            img.pixel_height,
            img.res_x,
            out_bm.width,
            out_bm.height,
            img.rotation,
            if lightened { ", lightened" } else { "" },
            if img_color != ImageColor::None || fill.is_some() { ", colour changed" } else { "" },
            t.elapsed().as_secs_f64()
        ));
        let changed = if apply_color_ok(img_color) { img_color } else { ImageColor::None };
        Ok(Processed { index: 0, resized: w.resize, copydot_fallback, main, under: None, mask, local, mask_fill: None, fill, img_color: changed, lightened, mask_recolored: false })
    } else {
        // Grayscale treated as line art (setting "grayscale"): near-black pixels (0–4, as
        // GrayscaleAnalysis.separateGray) become a resampled stencil mask drawn in black over
        // the remaining grayscale, which keeps its pixels.
        let (gw, gh, px) = extract::gray8_with_cs(doc, stream, img.resolved_cs.as_ref(), img.color_resources.as_ref()).map_err(ext_err)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(ProcessImageError::Cancelled);
        }
        let black: Vec<bool> = px.iter().map(|&v| v <= 4).collect();
        let mut residue: Vec<u8> = px.iter().map(|&v| if v <= 4 { 255 } else { v }).collect();
        let bm = tiff::Bitmap::from_bools(&black, gw, gh, 1);
        if let Some(dir) = debug_dir {
            write_debug_tiff(&bm, &dir.join(format!("{tag}_input.tiff")), log);
            write_debug_bytes(&dir.join(format!("{tag}_G.tiff")), &tiff::write_gray(gw, gh, &residue), log);
        }
        let (mut out_bm, risk, copydot_fallback) = if w.resize {
            let out = resize::resize_cancellable(&bm, img.resize_w, img.resize_h, &p, cancel).ok_or(ProcessImageError::Cancelled)?;
            (out.bitmap, Some(out.risk), out.copydot_fallback)
        } else {
            (bm, None, false)
        };
        if copydot_fallback {
            log.line(&format!(
                "p.{} {}: area coverage ratio out of range ({:.1}×{:.1} → {:.1}×{:.1} dpi), resampled with Mitchell",
                img.page, img.object_name, img.res_x, img.res_y, img.page_res_x, img.page_res_y
            ));
        }
        let lightened = holes(&mut out_bm)?;
        if let Some(dir) = debug_dir {
            write_debug_tiff(&out_bm, &dir.join(format!("{tag}.tiff")), log);
            if let Some(r) = &risk {
                write_risk(dir, &tag, r, log);
            }
        }
        let mut main_template = lopdf::Dictionary::new();
        main_template.set("Type", "XObject");
        main_template.set("Subtype", "Image");
        main_template.set("Width", out_bm.width as i64);
        main_template.set("Height", out_bm.height as i64);
        main_template.set("ImageMask", true);
        let (main, g4_rejected) = write::bitmap_xobject_checked(&main_template, &out_bm, Some(cancel));
        if g4_rejected {
            log.line(&format!("p.{} {}: CCITT G4 round trip failed, stored with Flate", img.page, img.object_name));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(ProcessImageError::Cancelled);
        }
        let mask_recolored = s.rewrites_black() && img.needs_black_change;
        let level = if mask_recolored { s.mask_black_level.clamp(0.0, 1.0) } else { 1.0 };
        let mask_fill = if img.active_overprint {
            format!("0 0 0 {} k", crate::pdf::content::fmt_num(f64::from(level)))
        } else {
            format!("{} g", crate::pdf::content::fmt_num(f64::from(1.0 - level)))
        };
        let mut cs_obj: Option<Object> = stream.dict.get(b"ColorSpace").ok().cloned();
        if img.owner_id.is_some() {
            if let Some(ref obj) = cs_obj {
                if let Some(resolved) = crate::pdf::colorspace::lookup_named(doc, obj, img.color_resources.as_ref()) {
                    if resolved != obj {
                        cs_obj = Some(resolved.clone());
                    }
                }
            }
        }
        let tone = stream.dict.get(b"ColorSpace").map_or(GrayTone::Device, |o| crate::pdf::colorspace::gray_tone(doc, o, img.color_resources.as_ref()));
        let convert_under_to_dg = !img.active_overprint && s.device_gray && img.needs_device_gray && tone != GrayTone::Unreadable;
        if convert_under_to_dg {
            if let GrayTone::Curve(lut) = &tone {
                crate::pdf::colorspace::remap_gray(&mut residue, lut);
            }
        }
        let mut under = write::gray_xobject(gw, gh, &residue, cs_obj);
        let mut img_color = ImageColor::None;
        if convert_under_to_dg {
            color::to_device_gray(&mut under.dict, 1, 1.0);
            if img.color_space != "DeviceGray" {
                img_color = ImageColor::DeviceGray(1.0);
            }
        }
        let local = if w.resize { placement(img, out_bm.width, out_bm.height) } else { Affine::IDENTITY };
        log.detail(&format!(
            "p.{} {}: grayscale {}×{} split → mask {}×{}{}{}{}",
            img.page,
            img.object_name,
            gw,
            gh,
            out_bm.width,
            out_bm.height,
            if lightened { ", lightened" } else { "" },
            if mask_recolored { ", K recolored" } else { "" },
            if img.active_overprint { ", overprint CMYK" } else { "" },
        ));
        Ok(Processed {
            index: 0,
            resized: w.resize,
            copydot_fallback,
            main,
            under: Some(under),
            mask: None,
            local,
            mask_fill: Some(mask_fill),
            fill: None,
            img_color,
            lightened,
            mask_recolored,
        })
    }
}

fn ext_err(e: ExtractError) -> ProcessImageError {
    match e {
        ExtractError::Unsupported(s) => ProcessImageError::Unsupported(s),
        ExtractError::Damaged(s) => ProcessImageError::Failed(s),
        ExtractError::TooLarge(s) => ProcessImageError::TooLarge(s),
    }
}

/// Matrix to put after the CTM at the `Do` so the new image lands on its canonical placement.
fn placement(img: &PlacedImage, new_w: u32, new_h: u32) -> Affine {
    let ctm = Affine::from_array(img.matrix);
    let target = write::canonical_placement(ctm, new_w, new_h, img.page_res_x, img.page_res_y, img.reflection_x, img.reflection_y);
    match ctm.inverse() {
        Some(inv) => inv.concat(target),
        None => target,
    }
}

/// Removes the temporary file of a save when dropped, unless it was renamed (`0` = None):
/// also when the save or the audit panics.
struct TempGuard(Option<PathBuf>);

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// The temporary file of a save: `.jbjtmp` appended to the whole output name, next to it
/// (`Libro.pdf` → `Libro.pdf.jbjtmp`). Replacing the extension instead made outputs that differ
/// only by it (`Libro.pdf`, `Libro.v2`, `Libro`) share one temporary file.
pub fn temp_path(output: &Path) -> PathBuf {
    let mut name = output.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".jbjtmp");
    output.with_file_name(name)
}

struct UntouchedSnapshot {
    page_id: lopdf::ObjectId,
    page_num: u32,
    /// The decoded content; None when it cannot be decoded (an unreadable page: the raw
    /// `/Contents` and `/Resources` entries are compared instead).
    content_bytes: Option<Vec<u8>>,
    /// Content JBJ cannot parse: the self-check does not walk it.
    unreadable: bool,
    contents_entry: Option<Object>,
    resources_entry: Option<Object>,
}

fn snapshot_untouched_pages(doc: &lopdf::Document, result: &scan::ScanResult) -> Result<Vec<UntouchedSnapshot>, JobError> {
    if result.untouched_page_ids.is_empty() {
        return Ok(Vec::new());
    }
    let pages = doc.get_pages();
    let mut out = Vec::with_capacity(result.untouched_page_ids.len());
    for (&page_num, &page_id) in &pages {
        if !result.untouched_page_ids.contains(&page_id) {
            continue;
        }
        let unreadable = result.unreadable_pages.contains(&page_num);
        let content_bytes = match crate::pdf::content::page_bytes(doc, page_id) {
            Ok(b) => Some(b),
            Err(_) if unreadable => None,
            Err(e) => return Err(JobError::Failed("unreadablePage", format!("{page_num}: {e}"))),
        };
        let page_dict = doc
            .get_dictionary(page_id)
            .map_err(|e| JobError::Failed("unreadablePage", format!("{page_num}: {e}")))?;
        out.push(UntouchedSnapshot {
            page_id,
            page_num,
            content_bytes,
            unreadable,
            contents_entry: page_dict.get(b"Contents").ok().cloned(),
            resources_entry: page_dict.get(b"Resources").ok().cloned(),
        });
    }
    Ok(out)
}

fn verify_document_before_save(
    doc: &lopdf::Document,
    expected_pages: u32,
    untouched: &[UntouchedSnapshot],
) -> Result<(), JobError> {
    use crate::pdf::content::{self, Tok};
    let pages = doc.get_pages();
    if pages.len() as u32 != expected_pages {
        return Err(JobError::Failed("rewrite", format!("page count changed ({} vs {expected_pages})", pages.len())));
    }
    fn deref_obj<'a>(doc: &'a lopdf::Document, o: &'a Object) -> &'a Object {
        doc.dereference(o).map(|(_, x)| x).unwrap_or(o)
    }
    let page_resources = |page_id: lopdf::ObjectId| -> Option<lopdf::Dictionary> {
        let (d, ids) = doc.get_page_resources(page_id).ok()?;
        let skip = usize::from(d.is_none());
        let mut base = d.cloned().or_else(|| ids.first().and_then(|id| doc.get_dictionary(*id).ok()).cloned())?;
        for id in ids.iter().skip(skip) {
            if let Ok(anc) = doc.get_dictionary(*id) {
                scan::inherit_subdict(doc, anc, &mut base, b"ColorSpace");
                scan::inherit_subdict(doc, anc, &mut base, b"ExtGState");
                scan::inherit_subdict(doc, anc, &mut base, b"XObject");
                scan::inherit_subdict(doc, anc, &mut base, b"Pattern");
            }
        }
        let mut cur = doc.get_dictionary(page_id).ok().and_then(|dict| dict.get(b"Parent").ok()).and_then(|o| o.as_reference().ok());
        let mut guard = HashSet::new();
        for _ in 0..64 {
            let Some(pid) = cur else { break };
            if !guard.insert(pid) {
                break;
            }
            let Ok(node) = doc.get_dictionary(pid) else { break };
            if let Some(anc_res) = node.get(b"Resources").ok().map(|o| deref_obj(doc, o)).and_then(|o| o.as_dict().ok()) {
                scan::inherit_subdict(doc, anc_res, &mut base, b"ColorSpace");
                scan::inherit_subdict(doc, anc_res, &mut base, b"ExtGState");
                scan::inherit_subdict(doc, anc_res, &mut base, b"XObject");
                scan::inherit_subdict(doc, anc_res, &mut base, b"Pattern");
            }
            cur = node.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        }
        Some(base)
    };
    for (&page_num, &page_id) in &pages {
        let mut visited_forms: HashSet<(lopdf::ObjectId, usize)> = HashSet::new();
        let res = page_resources(page_id);
        let snap = untouched.iter().find(|s| s.page_num == page_num);
        if let Some(snap) = snap.filter(|s| s.unreadable) {
            // not walked (it cannot be parsed): its decoded content must still be the same
            if let Some(before) = &snap.content_bytes {
                if content::page_bytes(doc, page_id).ok().as_ref() != Some(before) {
                    return Err(JobError::Failed("rewrite", format!("untouched page {page_num} was modified")));
                }
            }
            continue;
        }
        let bytes = content::page_bytes(doc, page_id)
            .map_err(|e| JobError::Failed("rewrite", format!("page {page_num} self-check: {e}")))?;
        if let Some(snap) = snap {
            if Some(&bytes) != snap.content_bytes.as_ref() {
                return Err(JobError::Failed("rewrite", format!("untouched page {page_num} was modified")));
            }
        }
        let mut stack: Vec<(Vec<content::Op>, Option<lopdf::Dictionary>, usize, usize)> = vec![(
            content::ops_with_resources(&bytes, doc, res.as_ref())
                .map_err(|e| JobError::Failed("rewrite", format!("page {page_num} self-check: {e}")))?,
            res,
            0,
            page_id.0 as usize,
        )];
        while let Some((ops, owner_res, depth, scope_tag)) = stack.pop() {
            let xo = owner_res
                .as_ref()
                .and_then(|r| r.get(b"XObject").ok())
                .map(|o| deref_obj(doc, o))
                .and_then(|o| o.as_dict().ok());
            let pats = owner_res
                .as_ref()
                .and_then(|r| r.get(b"Pattern").ok())
                .map(|o| deref_obj(doc, o))
                .and_then(|o| o.as_dict().ok());
            for op in ops {
                if op.operator == b"scn" || op.operator == b"SCN" {
                    if let Some(name) = op.operands.last().and_then(Tok::as_name) {
                        let pat_dict = pats.ok_or_else(|| JobError::Failed("rewrite", format!("page {page_num}: missing /Pattern dictionary")))?;
                        let entry = pat_dict.get(name).map_err(|_| {
                            JobError::Failed("rewrite", format!("page {page_num}: unresolved /Pattern /{}", String::from_utf8_lossy(name)))
                        })?;
                        let oid = entry.as_reference().ok();
                        if let Ok(st) = deref_obj(doc, entry).as_stream() {
                            if st.dict.get(b"PatternType").ok().map(|o| deref_obj(doc, o)).and_then(|o| o.as_i64().ok()) == Some(1) && depth < 24 {
                                if let Some(pid) = oid {
                                    let own = st.dict.get(b"Resources").ok().map(|o| deref_obj(doc, o)).and_then(|o| o.as_dict().ok()).cloned();
                                    let next_tag = if own.is_some() { pid.0 as usize } else { scope_tag };
                                    let next_res = match own {
                                        Some(mut o) => {
                                            if let Some(parent) = owner_res.as_ref() {
                                                scan::inherit_subdict(doc, parent, &mut o, b"ColorSpace");
                                                scan::inherit_subdict(doc, parent, &mut o, b"ExtGState");
                                                scan::inherit_subdict(doc, parent, &mut o, b"XObject");
                                                scan::inherit_subdict(doc, parent, &mut o, b"Pattern");
                                            }
                                            Some(o)
                                        }
                                        None => owner_res.clone(),
                                    };
                                    if visited_forms.insert((pid, next_tag)) {
                                        let pbytes = content::stream_bytes(doc, st)
                                            .map_err(|e| JobError::Failed("rewrite", format!("page {page_num} pattern {pid:?}: {e}")))?;
                                        let pops = content::ops_with_resources(&pbytes, doc, next_res.as_ref())
                                            .map_err(|e| JobError::Failed("rewrite", format!("page {page_num} pattern {pid:?}: {e}")))?;
                                        stack.push((pops, next_res, depth + 1, next_tag));
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }
                if op.operator != b"Do" {
                    continue;
                }
                let name = op
                    .operands
                    .last()
                    .and_then(Tok::as_name)
                    .ok_or_else(|| JobError::Failed("rewrite", format!("page {page_num}: Do without name")))?;
                let xo_dict = xo.ok_or_else(|| JobError::Failed("rewrite", format!("page {page_num}: missing /XObject dictionary")))?;
                let entry = xo_dict.get(name).map_err(|_| {
                    JobError::Failed("rewrite", format!("page {page_num}: unresolved /{} Do", String::from_utf8_lossy(name)))
                })?;
                let oid = entry.as_reference().ok();
                let st = deref_obj(doc, entry)
                    .as_stream()
                    .map_err(|e| JobError::Failed("rewrite", format!("page {page_num}: invalid XObject stream: {e}")))?;
                let subtype = st.dict.get(b"Subtype").ok().map(|o| deref_obj(doc, o)).and_then(|o| o.as_name().ok());
                if subtype == Some(b"Form") && depth < 24 {
                    if let Some(fid) = oid {
                        let own = st.dict.get(b"Resources").ok().map(|o| deref_obj(doc, o)).and_then(|o| o.as_dict().ok()).cloned();
                        let next_tag = if own.is_some() { fid.0 as usize } else { scope_tag };
                        let next_res = match own {
                            Some(mut o) => {
                                if let Some(parent) = owner_res.as_ref() {
                                    scan::inherit_subdict(doc, parent, &mut o, b"ColorSpace");
                                    scan::inherit_subdict(doc, parent, &mut o, b"ExtGState");
                                    scan::inherit_subdict(doc, parent, &mut o, b"XObject");
                                    scan::inherit_subdict(doc, parent, &mut o, b"Pattern");
                                }
                                Some(o)
                            }
                            None => owner_res.clone(),
                        };
                        if visited_forms.insert((fid, next_tag)) {
                            let fbytes = content::stream_bytes(doc, st)
                                .map_err(|e| JobError::Failed("rewrite", format!("page {page_num} form {fid:?}: {e}")))?;
                            let fops = content::ops_with_resources(&fbytes, doc, next_res.as_ref())
                                .map_err(|e| JobError::Failed("rewrite", format!("page {page_num} form {fid:?}: {e}")))?;
                            stack.push((fops, next_res, depth + 1, next_tag));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn write_risk(dir: &Path, tag: &str, risk: &resize::RiskMaps, log: &Log) {
    if let Some(m) = &risk.blur {
        write_debug_bytes(&dir.join(format!("{tag}.blur_risk.tif")), &tiff::write_gray(m.width, m.height, &m.pixels), log);
    }
    if let Some(m) = &risk.pattern {
        write_debug_bytes(&dir.join(format!("{tag}.pattern_risk.tif")), &tiff::write_gray(m.width, m.height, &m.pixels), log);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_file_appends_to_the_whole_name() {
        // Compared as paths, not strings: on Windows the folder is joined with `\`.
        let t = |p: &str| temp_path(Path::new(p));
        let out = |name: &str| Path::new("/out").join(name);
        assert_eq!(t("/out/Processed_Libro.pdf"), out("Processed_Libro.pdf.jbjtmp"));
        assert_eq!(t("/out/Libro.PDF"), out("Libro.PDF.jbjtmp"));
        assert_eq!(t("/out/Libro.v2"), out("Libro.v2.jbjtmp"));
        assert_eq!(t("/out/Libro"), out("Libro.jbjtmp"));
        assert_ne!(t("/out/Libro.v2"), t("/out/Libro.pdf"), "outputs that differ by extension never share a temporary file");
    }

    #[test]
    fn space_check_reports_needed_and_free_bytes() {
        let dir = std::env::temp_dir();
        assert!(check_space(&dir, 1).is_ok());
        match check_space(&dir, u64::MAX) {
            Err(JobError::Failed("noSpace", detail)) => {
                let v: Vec<u64> = detail.split(' ').map(|x| x.parse().unwrap()).collect();
                assert_eq!(v[0], u64::MAX);
                assert!(v[1] > 0);
            }
            other => panic!("{other:?}"),
        }
        // free space unknown (no such volume): nothing is refused
        assert!(check_space(Path::new("/nonexistent-jbj-volume/x"), u64::MAX).is_ok());
    }
}
