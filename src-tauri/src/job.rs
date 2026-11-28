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
use crate::pdf::extract::{self, ExtractError};
use crate::pdf::color::{self, Fill, FillChange};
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
/// rewrite 85–95, save 95–100.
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
}

#[derive(Debug)]
pub enum JobError {
    Cancelled,
    /// Short code + detail: "encrypted", "noPages", "open", "image", "rewrite", "write", "sameFile".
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
}

fn params_for(s: &Settings, img: &PlacedImage, debug: bool) -> Params {
    let printer = s.printers.get(s.selected_printer).filter(|pr| pr.x > 0.0 && pr.y > 0.0);
    Params {
        rotation_degrees: img.rotation,
        algorithm: Algorithm::from_setting(&s.algorithm),
        dither_mode: DitherMode::from_setting(&s.dither_mode),
        anti_alias: s.anti_alias,
        anti_alias_max: s.anti_alias_max,
        adaptive_downscale: s.adaptive_downscale,
        black_lift: s.black_lift,
        risk_maps: debug,
        scale: printer.map(|pr| (img.res_x / pr.x, img.res_y / pr.y)),
        source_dpi: (img.res_x > 0.0 && img.res_y > 0.0).then_some((img.res_x, img.res_y)),
        printer_dpi: printer.map(|pr| (pr.x, pr.y)),
        ..Params::default()
    }
}

/// Result of processing one image draw (phase 2, parallel).
struct Processed {
    index: usize,
    resized: bool,
    /// The new image and, for grayscale, the residue drawn under it.
    main: Stream,
    under: Option<Stream>,
    local: Affine,
    black_fill: bool,
    fill: Option<FillChange>,
    img_color: ImageColor,
    lightened: bool,
}

enum ProcessImageError {
    Cancelled,
    Unsupported(String),
    Failed(String),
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
    let level = s.mask_black_level;
    // "Inchiostro K", independent of the blue-noise holes: both can apply to the same image
    let recolor = s.rewrite_black && level < 0.99 && img.needs_black_change;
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
    SwapXObject { main: Stream, img_color: ImageColor },
}

enum OwnerEntry {
    Image(usize, OwnerItem),
    SwapForm { name: String, occurrence: u32, target: lopdf::ObjectId },
}

#[derive(Clone, Debug, PartialEq)]
enum ImageActionSig {
    Remove,
    Resize {
        xobject_id: Option<lopdf::ObjectId>,
        resize_w: u32,
        resize_h: u32,
        res_x_milli: i64,
        res_y_milli: i64,
        rot_micro: i64,
        geom_key: [i64; 6],
        holes: bool,
        img_color: ImageColor,
        fill: Option<FillChange>,
        color_resources: Option<lopdf::Dictionary>,
    },
    Holes {
        xobject_id: Option<lopdf::ObjectId>,
        img_color: ImageColor,
        fill: Option<FillChange>,
        color_resources: Option<lopdf::Dictionary>,
    },
    InPlaceColor {
        xobject_id: Option<lopdf::ObjectId>,
        img_color: ImageColor,
        fill: Option<FillChange>,
        color_resources: Option<lopdf::Dictionary>,
    },
}

fn image_action_sig(img: &PlacedImage, s: &Settings, has_mask: bool) -> Option<ImageActionSig> {
    let holes = has_mask && s.lighten_solid_blacks && s.black_coverage < 1.0 && img.needs_black_change && img.bitmap;
    let (img_color, fill) = color_plan(img, s);
    match img.action {
        Action::Remove => Some(ImageActionSig::Remove),
        Action::Resize if img.unsupported.is_none() => {
            let geom_arr = if img.rotation.abs() <= 0.001 {
                placement(img, img.resize_w, img.resize_h, s).to_array()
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
                res_x_milli: (img.res_x * 1000.0).round() as i64,
                res_y_milli: (img.res_y * 1000.0).round() as i64,
                rot_micro: (img.rotation * 1_000_000.0).round() as i64,
                geom_key: geom_arr.map(|v| (v * 100_000.0).round() as i64),
                holes,
                img_color,
                fill,
                color_resources: img.color_resources.clone(),
            })
        }
        _ if holes && img.unsupported.is_none() => Some(ImageActionSig::Holes {
            xobject_id: img.xobject_id,
            img_color,
            fill,
            color_resources: img.color_resources.clone(),
        }),
        _ if (img_color, fill) != (ImageColor::None, None) => Some(ImageActionSig::InPlaceColor {
            xobject_id: img.xobject_id,
            img_color,
            fill,
            color_resources: img.color_resources.clone(),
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
    child_swaps: Vec<((String, u32), lopdf::ObjectId)>,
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
    form_swaps: Vec<(OwnerRef, String, u32, lopdf::ObjectId)>,
    form_depth: HashMap<lopdf::ObjectId, usize>,
    form_fallbacks: HashMap<lopdf::ObjectId, Option<lopdf::Dictionary>>,
    /// Fill in force when each rewritten form starts (that of its invocations).
    form_entry_fill: HashMap<lopdf::ObjectId, Fill>,
}

/// Resolves shared and nested Form XObjects bottom-up so compatible draws share one form
/// while incompatible scales, rotations, removals, or implicit referrers get separate clones.
fn resolve_form_variants(
    doc: &mut lopdf::Document,
    result: &scan::ScanResult,
    s: &Settings,
    has_mask: bool,
    log: &Log,
) -> Result<FormResolution, JobError> {
    type DirectSigs = Vec<((String, u32), ImageActionSig)>;
    type ChildSwaps = Vec<((String, u32), lopdf::ObjectId)>;
    let mut direct_by_owner: HashMap<String, DirectSigs> = HashMap::new();
    for img in &result.images {
        if img.owner_id.is_some() {
            if let Some(sig) = image_action_sig(img, s, has_mask) {
                direct_by_owner.entry(img.owner_key.clone()).or_default().push(((img.name_in_owner.clone(), img.occurrence), sig));
            }
        }
    }

    let max_depth = result.form_invocations.iter().map(|f| f.depth).max().unwrap_or(0);
    let mut pending_child_swaps: HashMap<String, ChildSwaps> = HashMap::new();
    let mut assigned_form_by_inv: HashMap<String, lopdf::ObjectId> = HashMap::new();
    let mut form_swaps: Vec<(OwnerRef, String, u32, lopdf::ObjectId)> = Vec::new();
    let mut form_depth: HashMap<lopdf::ObjectId, usize> = HashMap::new();
    let mut form_fallbacks: HashMap<lopdf::ObjectId, Option<lopdf::Dictionary>> = HashMap::new();
    let mut form_entry_fill: HashMap<lopdf::ObjectId, Fill> = HashMap::new();

    for d in (1..=max_depth).rev() {
        let mut by_form: Vec<(lopdf::ObjectId, Vec<&scan::FormInvocation>)> = Vec::new();
        let mut idx_by_form: HashMap<lopdf::ObjectId, usize> = HashMap::new();
        for inv in result.form_invocations.iter().filter(|f| f.depth == d) {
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
            } else if result.unreadable_pages.is_empty()
                && !result.untouched_forms.contains(&form_id)
                && !write::form_has_implicit_referrers(doc, form_id)
            {
                Some(0)
            } else {
                None
            };

            let needs_clone = variants.iter().enumerate().any(|(idx, _)| Some(idx) != in_place_idx);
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

                for ((child_name, child_occ), child_target) in sig.child_swaps {
                    form_swaps.push((OwnerRef::Form(target_id), child_name, child_occ, child_target));
                }

                for inv in v_invs {
                    assigned_form_by_inv.insert(inv.key.clone(), target_id);
                    if target_id != form_id {
                        if inv.depth == 1 {
                            form_swaps.push((OwnerRef::Page(inv.page_id), inv.name_in_parent.clone(), inv.occurrence_in_parent, target_id));
                        } else {
                            pending_child_swaps
                                .entry(inv.parent_key.clone())
                                .or_default()
                                .push(((inv.name_in_parent.clone(), inv.occurrence_in_parent), target_id));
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

    Ok(FormResolution { effective_owner, form_swaps, form_depth, form_fallbacks, form_entry_fill })
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

pub fn run(job: JobInput, cancel: &AtomicBool, log: &Log, progress: &(dyn Fn(Progress) + Sync)) -> Result<Summary, JobError> {
    let t0 = Instant::now();
    let s = job.settings;
    let debug = s.debug;
    let check = || if cancel.load(Ordering::Relaxed) { Err(JobError::Cancelled) } else { Ok(()) };
    if same_file(&job.input, &job.output) {
        return Err(JobError::Failed("sameFile", job.output.display().to_string()));
    }
    let printer = &s.printers[s.selected_printer];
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
        scan::ScanError::Cancelled => JobError::Cancelled,
    })?;
    check()?;

    // ── 1b. find images (scan) ──
    let opts = ScanOptions::from_settings(s);
    let result = scan::scan_cancellable(&doc, &opts, cancel, |page, total| {
        progress(Progress { phase: "find", done: page as usize, total: total as usize, percent: 20.0 * page as f64 / total.max(1) as f64 });
    })
    .map_err(|e| match e {
        scan::ScanError::Cancelled => JobError::Cancelled,
        other => JobError::Failed("open", other.to_string()),
    })?;
    check()?;
    log.line(&format!(
        "scan: {} pages, {} image draws, {} need an action (resize {}, remove {}, lighten-only {}, devicegray-only {}), {} unsupported",
        result.pages, result.images_seen, result.images.len(), result.counts.resize, result.counts.remove, result.counts.lighten_only, result.counts.device_gray_only, result.unsupported
    ));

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

    // ── decide what is processed now ──
    let mut summary = Summary { pages: result.pages, ..Default::default() };
    let coverage = s.black_coverage;
    let wants_holes = |img: &PlacedImage| s.lighten_solid_blacks && coverage < 1.0 && img.needs_black_change && img.bitmap;
    let mask: Option<BlueNoiseMask> = if result.images.iter().any(|i| i.action != Action::Remove && wants_holes(i)) {
        let t = Instant::now();
        let m = BlueNoiseMask::new(printer.x, printer.y, coverage.max(0.01), s.black_relief_edge_keep_pixels, s.black_relief_min_solid_area_pixels, s.solid_black_threshold);
        log.line(&format!("blue-noise mask ready in {:.1}s (coverage {:.0} %)", t.elapsed().as_secs_f64(), coverage * 100.0));
        Some(m)
    } else {
        None
    };

    let FormResolution { effective_owner, form_swaps, form_depth, form_fallbacks, form_entry_fill } =
        resolve_form_variants(&mut doc, &result, s, mask.is_some(), log)?;
    let images = result.images;

    let mut work: Vec<Work> = Vec::new();
    let mut to_remove: Vec<usize> = Vec::new();
    let mut in_place: Vec<usize> = Vec::new();
    // a form drawn several times is changed once: the image inside it is the same stream
    let mut done_keys: HashSet<(OwnerRef, String, u32)> = HashSet::new();
    for (i, img) in images.iter().enumerate() {
        if !done_keys.insert((effective_owner[i], img.name_in_owner.clone(), img.occurrence)) {
            summary.shared += 1;
            continue;
        }
        let holes = mask.is_some() && wants_holes(img);
        match img.action {
            Action::Remove => to_remove.push(i),
            Action::Resize if img.unsupported.is_none() => work.push(Work { index: i, resize: true, holes }),
            _ => {
                if let Some(f) = &img.unsupported {
                    summary.left_unsupported += 1;
                    log.line(&format!("p.{} {}: pixels left as they are ({f} not supported yet)", img.page, img.object_name));
                }
                // right resolution (or unreadable pixels): holes need the pixels, colours do not
                if holes && img.unsupported.is_none() {
                    work.push(Work { index: i, resize: false, holes: true });
                } else if color_plan(img, s) != (ImageColor::None, None) {
                    in_place.push(i);
                }
            }
        }
    }

    // ── 2. resample / lighten (parallel, memory-bounded batches, fail-fast) ──
    let total = work.len();
    let finished = AtomicUsize::new(0);
    progress(Progress { phase: "resample", done: 0, total, percent: 20.0 });
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build().map_err(|e| JobError::Failed("image", e.to_string()))?;
    let doc_ref = &doc;
    let mask_ref = mask.as_ref();
    let effective_pixels = |w: &Work| -> u64 {
        let img = &images[w.index];
        let raw_px = if w.resize { u64::from(img.resize_w) * u64::from(img.resize_h) } else { u64::from(img.pixel_width) * u64::from(img.pixel_height) };
        if w.resize && s.algorithm == "copydot" && img.rotation.abs() <= 0.001 && !w.holes && img.bitmap {
            raw_px / 8
        } else {
            raw_px
        }
    };
    let mut worker_items: Vec<WorkerItem> = Vec::with_capacity(total);
    let mut pos = 0;
    while pos < work.len() {
        check()?;
        let px0 = effective_pixels(&work[pos]);
        let end = if px0 > 60_000_000 {
            pos + 1
        } else if px0 > 20_000_000 {
            let mut e = pos + 1;
            while e < work.len() && e - pos < 2 && effective_pixels(&work[e]) <= 60_000_000 {
                e += 1;
            }
            e
        } else {
            let mut e = pos + 1;
            while e < work.len() && e - pos < 16 && effective_pixels(&work[e]) <= 20_000_000 {
                e += 1;
            }
            e
        };
        let chunk_items: Vec<WorkerItem> = pool.install(|| {
            work[pos..end]
                .par_iter()
                .map(|w| -> Result<WorkerItem, JobError> {
                    check()?;
                    let img = &images[w.index];
                    let item = match process_image(doc_ref, img, s, *w, mask_ref, debug_dir.as_deref(), cancel, log) {
                        Ok(out) => WorkerItem::Done(Box::new(Processed { index: w.index, resized: w.resize, ..out })),
                        Err(ProcessImageError::Cancelled) => return Err(JobError::Cancelled),
                        Err(ProcessImageError::Unsupported(reason)) => WorkerItem::Unsupported { index: w.index, reason },
                        Err(ProcessImageError::Failed(e)) => {
                            return Err(JobError::Failed("image", format!("page {} image {}: {e}", img.page, img.object_name)));
                        }
                    };
                    let n = finished.fetch_add(1, Ordering::Relaxed) + 1;
                    progress(Progress { phase: "resample", done: n, total, percent: 20.0 + 65.0 * n as f64 / total.max(1) as f64 });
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
                summary.left_unsupported += 1;
                let img = &images[index];
                log.line(&format!("p.{} {}: pixels left as they are ({reason} not supported yet)", img.page, img.object_name));
                if color_plan(img, s) != (ImageColor::None, None) {
                    in_place.push(index);
                }
            }
        }
    }
    summary.resampled = processed.iter().filter(|p| p.resized).count();
    summary.lightened = processed.iter().filter(|p| p.lightened).count();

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
            let mut results: Vec<(usize, ImageColor, bool, lopdf::Dictionary)> = Vec::with_capacity(indices.len());
            {
                let st = doc.get_object(id).and_then(|o| o.as_stream()).map_err(|e| JobError::Failed("image", e.to_string()))?;
                for &i in &indices {
                    let img = &images[i];
                    let (img_color, _) = color_plan(img, s);
                    let empty = extract::empty_bit(&doc, &st.dict, img.resolved_cs.as_ref(), false);
                    let mut dict = st.dict.clone();
                    let changed = apply_image_color(&doc, &mut dict, img_color, empty, img.color_resources.as_ref());
                    results.push((i, img_color, changed, dict));
                }
            }
            let first = &results[0];
            let all_same = results.iter().all(|(_, _, ch, d)| *ch == first.2 && d == &first.3);
            let can_mutate_in_place = result.unreadable_pages.is_empty()
                && !result.untouched_xobjects.contains(&id)
                && !untouched_in_images.contains(&id)
                && !conflicting_shared.contains(&id)
                && !implicit_drawers
                && !write::xobject_has_non_resource_referrers(&doc, id)
                && all_same;
            if can_mutate_in_place {
                if first.2 {
                    count_color(&mut summary, first.1);
                    if let Ok(st_mut) = doc.get_object_mut(id).and_then(|o| o.as_stream_mut()) {
                        st_mut.dict = first.3.clone();
                    }
                    let img = &images[first.0];
                    log.detail(&format!("p.{} {}: {:?} (in place)", img.page, img.object_name, first.1));
                }
            } else if results.iter().any(|(_, _, ch, _)| *ch) {
                let st_orig = doc.get_object(id).and_then(|o| o.as_stream()).map_err(|e| JobError::Failed("image", e.to_string()))?.clone();
                for (i, img_color, changed, dict) in results {
                    if changed {
                        let mut cloned = st_orig.clone();
                        cloned.dict = dict;
                        let img = &images[i];
                        log.detail(&format!("p.{} {}: {:?} (cloned shared XObject)", img.page, img.object_name, img_color));
                        push(effective_owner[i], OwnerEntry::Image(i, OwnerItem::SwapXObject { main: cloned, img_color }), &mut by_owner);
                    }
                }
            }
        }
    }

    // ── 3b. rewrite each owner stream ──
    for p in processed {
        let i = p.index;
        push(effective_owner[i], OwnerEntry::Image(i, OwnerItem::Replace(Box::new(p))), &mut by_owner);
    }
    for &i in &to_remove {
        push(effective_owner[i], OwnerEntry::Image(i, OwnerItem::Remove), &mut by_owner);
    }
    for (owner, name, occurrence, target) in form_swaps {
        push(owner, OwnerEntry::SwapForm { name, occurrence, target }, &mut by_owner);
    }
    // Rewrite deepest Forms first, then enclosing Forms, then Pages.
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
                    OwnerEntry::SwapForm { .. } => None,
                })
            }),
            OwnerRef::Page(_) => None,
        };
        let existing = write::owner_content(&doc, *owner).ok().map(|c| write::drawn_names(&c)).unwrap_or_default();
        let mut taken: HashSet<String> = existing;
        let xobjects_now = lopdf::Dictionary::new();
        let mut form_names: HashMap<lopdf::ObjectId, String> = HashMap::new();
        let initial_fill = match owner {
            OwnerRef::Form(fid) => form_entry_fill.get(fid).cloned().unwrap_or_default(),
            OwnerRef::Page(_) => Fill::default(),
        };
        let mut changes =
            OwnerChanges { owner: *owner, new_xobjects: vec![], new_xobject_refs: vec![], edits: vec![], fallback_resources: fallback, initial_fill };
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
                        OwnerItem::SwapXObject { main, img_color } => {
                            let new_name = write::free_name(&xobjects_now, &img.name_in_owner, &mut taken);
                            count_color(&mut summary, img_color);
                            changes.new_xobjects.push((new_name.clone(), main));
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
                            changes.new_xobjects.push((new_name.clone(), p.main));
                            changes.edits.push(Edit {
                                name,
                                occurrence,
                                kind: EditKind::Replace { new_name, local: p.local, under, black_fill: p.black_fill, fill: p.fill },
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
        progress(Progress { phase: "rewrite", done: k + 1, total: owners_total, percent: 85.0 + 10.0 * (k + 1) as f64 / owners_total.max(1) as f64 });
    }
    check()?;
    // replaced / removed images and old content streams are no longer referenced; always
    // pruned, also with nothing rewritten (stale object-stream / xref-stream containers)
    let pruned = write::prune_unused(&mut doc, &touched);
    log.detail(&format!("{pruned} unused objects dropped"));
    if pruned > 0 && !doc.is_encrypted() {
        // close the gaps the dropped objects leave (no free xref entries / split /Index)
        doc.renumber_objects();
    }

    // ── 4. save (temporary file, then rename: a failed save never leaves half a PDF) ──
    progress(Progress { phase: "save", done: 0, total: 1, percent: 95.0 });
    let tmp = job.output.with_extension("pdf.jbjtmp");
    // object streams in the source: compressed xref entries (also those a classic table
    // brings in through /XRefStm in hybrid files). An xref stream with only plain entries
    // has none, so the output stays classic too.
    let modern = !doc.is_encrypted() && doc.reference_table.entries.values().any(|e| matches!(e, lopdf::xref::XrefEntry::Compressed { .. }));
    if modern && doc.version.as_str() < "1.5" {
        // object and xref streams are PDF 1.5
        doc.version = "1.5".to_string();
    }
    let save = (|| -> std::io::Result<()> {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        // a source with object streams keeps them (a plain save would write every small
        // object uncompressed); classic files stay classic
        if modern {
            doc.save_modern(&mut f).map_err(std::io::Error::other)?;
        } else {
            doc.save_to(&mut f).map_err(std::io::Error::other)?;
        }
        std::io::Write::flush(&mut f)?;
        drop(f);
        if cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("cancelled"));
        }
        std::fs::rename(&tmp, &job.output)
    })();
    if let Err(e) = save {
        let _ = std::fs::remove_file(&tmp);
        if cancel.load(Ordering::Relaxed) {
            return Err(JobError::Cancelled);
        }
        return Err(JobError::Failed("write", format!("{}: {e}", job.output.display())));
    }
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
        let mut bm = extract::bitmap(doc, stream, cs, img.is_stencil).map_err(ext_err)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(ProcessImageError::Cancelled);
        }
        if let Some(dir) = debug_dir {
            write_debug_tiff(&bm, &dir.join(format!("{tag}_input.tiff")), log);
        }
        let (mut out_bm, risk) = if w.resize {
            let out = resize::resize_cancellable(&bm, img.resize_w, img.resize_h, &p, cancel).ok_or(ProcessImageError::Cancelled)?;
            (out.bitmap, Some(out.risk))
        } else {
            (std::mem::replace(&mut bm, tiff::Bitmap::blank(1, 1, 1)), None)
        };
        let lightened = holes(&mut out_bm)?;
        if let Some(dir) = debug_dir {
            write_debug_tiff(&out_bm, &dir.join(format!("{tag}.tiff")), log);
            if let Some(r) = &risk {
                write_risk(dir, &tag, r, log);
            }
        }
        let mut main = write::bitmap_xobject(&stream.dict, &out_bm);
        // the new samples keep the original meaning, so the original polarity still applies
        let (img_color, fill) = color_plan(img, s);
        let applied = apply_image_color(doc, &mut main.dict, img_color, out_bm.photometric, img.color_resources.as_ref());
        let img_color = if applied { img_color } else { ImageColor::None };
        if img_color == ImageColor::None && img.owner_id.is_some() {
            inline_inherited_colorspace(doc, &mut main.dict, img.color_resources.as_ref());
        }
        let local = if w.resize { placement(img, out_bm.width, out_bm.height, s) } else { Affine::IDENTITY };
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
        Ok(Processed { index: 0, resized: w.resize, main, under: None, local, black_fill: false, fill, img_color: changed, lightened })
    } else {
        // Grayscale treated as line art (setting "grayscale"): near-black pixels (0–4, as
        // GrayscaleAnalysis.separateGray) become a resampled stencil mask drawn in black over
        // the remaining grayscale, which keeps its pixels.
        let (gw, gh, px) = extract::gray8_with_cs(doc, stream, img.resolved_cs.as_ref(), img.color_resources.as_ref()).map_err(ext_err)?;
        if cancel.load(Ordering::Relaxed) {
            return Err(ProcessImageError::Cancelled);
        }
        let black: Vec<bool> = px.iter().map(|&v| v <= 4).collect();
        let residue: Vec<u8> = px.iter().map(|&v| if v <= 4 { 255 } else { v }).collect();
        let bm = tiff::Bitmap::from_bools(&black, gw, gh, 1);
        let out = resize::resize_cancellable(&bm, img.resize_w, img.resize_h, &p, cancel).ok_or(ProcessImageError::Cancelled)?;
        if let Some(dir) = debug_dir {
            write_debug_tiff(&bm, &dir.join(format!("{tag}_input.tiff")), log);
            write_debug_bytes(&dir.join(format!("{tag}_G.tiff")), &tiff::write_gray(gw, gh, &residue), log);
            write_debug_tiff(&out.bitmap, &dir.join(format!("{tag}.tiff")), log);
            write_risk(dir, &tag, &out.risk, log);
        }
        let ob = &out.bitmap;
        let logical: Vec<bool> = (0..ob.height).flat_map(|y| (0..ob.width).map(move |x| (x, y))).map(|(x, y)| ob.is_black(x, y)).collect();
        let main = write::mask_xobject(&logical, ob.width, ob.height);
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
        let mut under = write::gray_xobject(gw, gh, &residue, cs_obj);
        if s.device_gray && img.needs_device_gray {
            color::to_device_gray(&mut under.dict, 1, 1.0);
        }
        let local = placement(img, ob.width, ob.height, s);
        log.detail(&format!("p.{} {}: grayscale {}×{} split → mask {}×{} + gray residue", img.page, img.object_name, gw, gh, ob.width, ob.height));
        Ok(Processed { index: 0, resized: w.resize, main, under: Some(under), local, black_fill: true, fill: None, img_color: ImageColor::None, lightened: false })
    }
}

fn ext_err(e: ExtractError) -> ProcessImageError {
    match e {
        ExtractError::Unsupported(s) => ProcessImageError::Unsupported(s),
        ExtractError::Damaged(s) => ProcessImageError::Failed(s),
    }
}

/// Matrix to put after the CTM at the `Do` so the new image lands on its canonical placement.
fn placement(img: &PlacedImage, new_w: u32, new_h: u32, s: &Settings) -> Affine {
    let p = &s.printers[s.selected_printer];
    let ctm = Affine::from_array(img.matrix);
    let target = write::canonical_placement(ctm, new_w, new_h, p.x, p.y, img.reflection_x, img.reflection_y);
    match ctm.inverse() {
        Some(inv) => inv.concat(target),
        None => target,
    }
}

fn write_risk(dir: &Path, tag: &str, risk: &resize::RiskMaps, log: &Log) {
    if let Some(m) = &risk.blur {
        write_debug_bytes(&dir.join(format!("{tag}.blur_risk.tif")), &tiff::write_gray(m.width, m.height, &m.pixels), log);
    }
    if let Some(m) = &risk.pattern {
        write_debug_bytes(&dir.join(format!("{tag}.pattern_risk.tif")), &tiff::write_gray(m.width, m.height, &m.pixels), log);
    }
}
